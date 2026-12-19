//! Named message contexts shared by LLM / AGENT_LOOP / TOOL_VISIBILITY nodes.
//!
//! Contexts are stored in the workflow variable map under a reserved prefix
//! (`__msg_ctx__`) so they are part of the execution state (checkpoints and
//! variable snapshots) and readable from any node in the workflow.
//!
//! A per-array ledger (`__msg_ledger__`) tracks versions and the emission
//! guard only. Budget decisions never read a cached estimate; they rescan
//! the projection via `stable_projection` at the call site.

use dashmap::DashMap;
use serde_json::Value;
use wf_types::llm::TokenLedger;
use wf_types::message::Message;

/// Variable-map prefix for named message contexts.
pub const CONTEXT_PREFIX: &str = "__msg_ctx__";
/// Variable-map prefix for the archived (append-only) history of a named
/// message context. Compression and re-registration relocate the previous
/// active messages here instead of dropping them, so context history is
/// never lost; the checkpoint promotes this into the `message_contexts`
/// domain.
pub const CONTEXT_HISTORY_PREFIX: &str = "__msg_ctx_hist__";
/// Variable-map prefix for the per-array estimation ledger (decision track).
pub const LEDGER_PREFIX: &str = "__msg_ledger__";
/// Variable-map prefix for the per-array compaction bookkeeping. One
/// `CompactionState` per named array, persisted with the variable map so
/// checkpoints restore the block table with the execution state.
pub const COMPACTION_PREFIX: &str = "__msg_compact__";
/// Variable-map prefix for the per-array message sequence map. One entry
/// per named array carrying the next sequence number plus the stable
/// message-id to sequence coordinate used for plan slicing and range checks.
pub const SEQ_PREFIX: &str = "__msg_seq__";
/// Variable-map prefix for the per-array manual folding anchors. One anchor
/// list per named array, persisted with the variable map so checkpoints
/// restore the folded view with the execution state.
pub const ANCHOR_PREFIX: &str = "__msg_anchor__";
/// Default context used when a node does not name one.
pub const DEFAULT_CONTEXT_ID: &str = "current";
/// Variable-map key carrying the compression nesting depth of an execution.
/// Triggered summary runs carry a depth above zero; emission paths refuse to
/// emit at depth above zero so a summary of an already over-budget snapshot
/// never recurses into its own compression chain.
pub const COMPRESSION_DEPTH_KEY: &str = "__compression_depth__";

/// Compression nesting depth of an execution (zero for main executions).
pub fn compression_depth(variables: &DashMap<String, Value>) -> u64 {
    variables
        .get(COMPRESSION_DEPTH_KEY)
        .and_then(|entry| entry.as_u64())
        .unwrap_or(0)
}

/// Record the compression nesting depth of an execution (set by the
/// triggered-subworkflow runner from the compression service input).
pub fn set_compression_depth(variables: &DashMap<String, Value>, depth: u64) {
    variables.insert(
        COMPRESSION_DEPTH_KEY.to_string(),
        Value::Number(serde_json::Number::from(depth)),
    );
}

/// Clear the in-flight compression record persisted in the execution tracker
/// state, but only while it still anchors `expected_version` (a newer run
/// for the same target is never cleared by an older anchor). Completion and
/// failure paths in the runtime only hold the variable map (never the live
/// tracker lock), so they release the backpressure anchor through this
/// persisted copy. Uses the shared `check_anchor` predicate with the live
/// `TokenUsageTracker::end_compression_flight` path.
pub fn clear_tracker_flight(
    variables: &DashMap<String, Value>,
    context_id: &str,
    expected_version: u64,
) {
    let key = super::handler::llm::token_budget::TRACKER_STATE_KEY;
    let Some(state_value) = variables.get(key).map(|entry| entry.clone()) else {
        return;
    };
    let Ok(mut state) =
        serde_json::from_value::<wf_execution_shared::TokenTrackerState>(state_value)
    else {
        return;
    };
    let anchored = state
        .compression_flights
        .get(&normalize_id(context_id))
        .is_some_and(|flight| wf_execution_shared::check_anchor(flight.version, expected_version));
    if anchored {
        state.compression_flights.remove(&normalize_id(context_id));
        if let Ok(value) = serde_json::to_value(&state) {
            variables.insert(key.to_string(), value);
        }
    }
}

/// Release an expired in-flight compression record persisted in the
/// execution tracker state. Returns the anchor version when a record
/// expired at `now_ms`, otherwise leaves the map untouched. Uses the same
/// expiry predicate as the live tracker so workflow and agent emitters
/// release lost completions identically.
pub fn take_expired_tracker_flight(
    variables: &DashMap<String, Value>,
    context_id: &str,
    now_ms: i64,
    timeout_ms: u64,
) -> Option<u64> {
    let key = super::handler::llm::token_budget::TRACKER_STATE_KEY;
    let state_value = variables.get(key).map(|entry| entry.clone())?;
    let mut state: wf_execution_shared::TokenTrackerState =
        serde_json::from_value(state_value).ok()?;
    let expired = wf_execution_shared::TokenUsageTracker::expired_flight_version(
        &state,
        &normalize_id(context_id),
        now_ms,
        timeout_ms,
    )?;
    state.compression_flights.remove(&normalize_id(context_id));
    serde_json::to_value(&state)
        .ok()
        .map(|value| variables.insert(key.to_string(), value))?;
    Some(expired)
}

fn normalize_id(context_id: &str) -> String {
    if context_id.is_empty() {
        DEFAULT_CONTEXT_ID.to_string()
    } else {
        context_id.to_string()
    }
}

fn context_key(context_id: &str) -> String {
    format!("{}{}", CONTEXT_PREFIX, normalize_id(context_id))
}

fn history_key(context_id: &str) -> String {
    format!("{}{}", CONTEXT_HISTORY_PREFIX, normalize_id(context_id))
}

fn ledger(variables: &DashMap<String, Value>) -> TokenLedger {
    variables
        .get(LEDGER_PREFIX)
        .and_then(
            |entry| match serde_json::from_value::<TokenLedger>(entry.clone()) {
                Ok(parsed) => Some(parsed),
                Err(e) => {
                    tracing::warn!(
                        key = LEDGER_PREFIX,
                        error = %e,
                        "token ledger is corrupted, degrading to empty ledger"
                    );
                    None
                }
            },
        )
        .unwrap_or_default()
}

fn store_ledger(variables: &DashMap<String, Value>, ledger: &TokenLedger) {
    match serde_json::to_value(ledger) {
        Ok(value) => {
            variables.insert(LEDGER_PREFIX.to_string(), value);
        }
        Err(e) => tracing::error!(
            key = LEDGER_PREFIX,
            error = %e,
            "failed to serialize token ledger; the stored estimate stays at the last good version"
        ),
    }
}

/// Read the message list of a named context (empty when absent). Pure read:
/// no ledger side effect. Budget decisions never read the ledger estimate;
/// they rescan the projection via `stable_projection`. The ledger keeps
/// only the version and the emission guard.
pub fn get_context(variables: &DashMap<String, Value>, context_id: &str) -> Vec<Message> {
    let messages: Vec<Message> = match variables.get(&context_key(context_id)) {
        Some(entry) => match serde_json::from_value(entry.clone()) {
            Ok(parsed) => parsed,
            Err(e) => {
                tracing::warn!(
                    key = context_key(context_id),
                    error = %e,
                    "message context is corrupted, degrading to empty context"
                );
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    messages
}

/// Append messages to a named context, creating it when needed. The ledger
/// records only the newly added messages (incremental, O(new messages)).
pub fn append_context(
    variables: &DashMap<String, Value>,
    context_id: &str,
    messages: Vec<Message>,
) {
    if messages.is_empty() {
        return;
    }
    ensure_seq_for_messages(variables, context_id, &messages);
    let added_tokens =
        wf_llm::count::estimate_messages_with(&messages, &context_estimator(variables, context_id))
            as u64;
    let added_count = messages.len();
    let mut existing = get_context(variables, context_id);
    existing.extend(messages);
    if let Ok(value) = serde_json::to_value(&existing) {
        variables.insert(context_key(context_id), value);
    }
    let mut ledger = ledger(variables);
    ledger.append(&normalize_id(context_id), added_tokens, added_count);
    store_ledger(variables, &ledger);
}

/// Replace the active content of a named context. History is preserved: the
/// previous active messages are moved into the context's archived history
/// (`CONTEXT_HISTORY_PREFIX`, message-id-deduplicated, append-only) before the
/// new content becomes the active view. The ledger entry is marked dirty
/// (estimate recomputed lazily on the next read) and its version bumped so
/// stale compression guards are invalidated.
pub fn register_context(
    variables: &DashMap<String, Value>,
    context_id: &str,
    messages: Vec<Message>,
) {
    // Archive the outgoing active messages instead of dropping them.
    let previous = get_context(variables, context_id);
    if !previous.is_empty() {
        let mut history = archived_history(variables, context_id);
        let known: std::collections::HashSet<String> =
            history.iter().map(|m| m.id.clone()).collect();
        for message in previous {
            if !known.contains(&message.id) {
                history.push(message);
            }
        }
        if let Ok(value) = serde_json::to_value(&history) {
            variables.insert(history_key(context_id), value);
        }
    }
    ensure_seq_for_messages(variables, context_id, &messages);
    if let Ok(value) = serde_json::to_value(&messages) {
        variables.insert(context_key(context_id), value);
    }
    let mut ledger = ledger(variables);
    ledger.replace(&normalize_id(context_id));
    ledger.recompute(
        &normalize_id(context_id),
        wf_llm::count::estimate_messages_with(&messages, &context_estimator(variables, context_id))
            as u64,
        messages.len(),
    );
    store_ledger(variables, &ledger);
    mark_compaction_dirty(variables, context_id);
}

/// Read the full lossless history of a named context: the archived
/// messages followed by the active view, deduplicated by message id.
/// This is the record checkpoints persist; `get_context` returns the
/// active view only (what LLM nodes assemble).
pub fn get_context_history(variables: &DashMap<String, Value>, context_id: &str) -> Vec<Message> {
    let mut full = archived_history(variables, context_id);
    let known: std::collections::HashSet<String> = full.iter().map(|m| m.id.clone()).collect();
    for message in get_context(variables, context_id) {
        if !known.contains(&message.id) {
            full.push(message);
        }
    }
    full
}

/// Read only the archived (already superseded) messages of a named
/// context, without the active view. Checkpoint builders merge both
/// sides via [`get_context_history`]; this accessor exists for
/// diagnostics and retention accounting.
pub fn archived_history(variables: &DashMap<String, Value>, context_id: &str) -> Vec<Message> {
    match variables.get(&history_key(context_id)) {
        Some(entry) => serde_json::from_value(entry.clone()).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Undo the last view switch (compression, filter, re-registration):
/// the full lossless history becomes the active view again and the
/// archive is cleared (its content now lives in the active array).
/// History was never deleted, so undoing costs nothing.
pub fn restore_full_history(variables: &DashMap<String, Value>, context_id: &str) {
    let full = get_context_history(variables, context_id);
    ensure_seq_for_messages(variables, context_id, &full);
    if let Ok(value) = serde_json::to_value(&full) {
        variables.insert(context_key(context_id), value);
    }
    variables.remove(&history_key(context_id));
    let mut ledger = ledger(variables);
    ledger.replace(&normalize_id(context_id));
    ledger.recompute(
        &normalize_id(context_id),
        wf_llm::count::estimate_messages_with(&full, &context_estimator(variables, context_id))
            as u64,
        full.len(),
    );
    store_ledger(variables, &ledger);
    mark_compaction_dirty(variables, context_id);
}

/// Whether one message output entry requests append instead of replace.
/// Missing or any other value keeps the historical replace behavior.
/// Callers pass the single `message_outputs` entry object.
pub fn message_output_is_append(entry: &Value) -> bool {
    entry
        .get("output_mode")
        .and_then(|v| v.as_str())
        .is_some_and(|mode| mode.eq_ignore_ascii_case("append"))
}

/// Whether one message input entry requests the full lossless history
/// (archived plus active) instead of the active view only.
pub fn message_input_includes_history(entry: &Value) -> bool {
    entry
        .get("include_history")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Whether a single-context node config requests the full history on read.
/// `LLM` keeps active-only reads by default; `include_history: true` opts
/// into the archived plus active merge.
pub fn config_includes_history(config: &Value) -> bool {
    config
        .get("include_history")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Whether a single-context node config explicitly requests replace on write.
pub fn config_output_is_replace(config: &Value) -> bool {
    config
        .get("output_mode")
        .and_then(|v| v.as_str())
        .is_some_and(|mode| mode.eq_ignore_ascii_case("replace"))
}

/// Read one named context honoring an explicit history request.
pub fn get_context_selected(
    variables: &DashMap<String, Value>,
    context_id: &str,
    include_history: bool,
) -> Vec<Message> {
    if include_history {
        get_context_history(variables, context_id)
    } else {
        get_context(variables, context_id)
    }
}

/// Write one named context honoring an explicit append request. Append is
/// incremental: messages already present in the active view or the archive
/// (matched by message id) are skipped, so re-exporting a full conversation
/// that contains the seeded prefix never duplicates history. The ledger only
/// meters the newly added messages.
pub fn write_context_selected(
    variables: &DashMap<String, Value>,
    context_id: &str,
    messages: Vec<Message>,
    append: bool,
) {
    if append {
        append_context_delta(variables, context_id, messages);
    } else {
        register_context(variables, context_id, messages);
    }
}

/// Append only the messages not already present in the target context.
/// Presence is checked against the active view plus the archived history by
/// message id, mirroring the deduplication of the full-history read. An
/// empty remainder is a no-op and leaves the ledger untouched.
pub fn append_context_delta(
    variables: &DashMap<String, Value>,
    context_id: &str,
    messages: Vec<Message>,
) {
    if messages.is_empty() {
        return;
    }
    let empty_ids = messages.iter().filter(|m| m.id.is_empty()).count();
    if empty_ids > 0 {
        tracing::warn!(
            context_id = %normalize_id(context_id),
            empty_ids,
            "appending messages with empty ids; they are treated as new and never deduplicated"
        );
    }
    let known: std::collections::HashSet<String> = get_context_history(variables, context_id)
        .into_iter()
        .map(|m| m.id)
        .collect();
    let fresh: Vec<Message> = messages
        .into_iter()
        .filter(|m| m.id.is_empty() || !known.contains(&m.id))
        .collect();
    if fresh.is_empty() {
        return;
    }
    append_context(variables, context_id, fresh);
}

/// Apply `message_outputs` mapping from a child scope back to the parent:
/// read `internal_name` in the child and write it to `target_context_id` in
/// the parent. `output_mode: append` accumulates incrementally, otherwise the
/// write replaces the parent active view (archiving it first) and the child
/// archive merges into the parent archive either way. Entries missing from
/// the child are skipped unless required, mirroring the seeding gate.
pub fn apply_message_outputs(
    child: &DashMap<String, Value>,
    parent: &DashMap<String, Value>,
    mappings: &Value,
    owner: &str,
) -> Result<usize, String> {
    let Some(entries) = mappings.as_array() else {
        return Ok(0);
    };
    let mut written = 0;
    for entry in entries {
        let internal_name = entry
            .get("internal_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let target_context_id = entry
            .get("target_context_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let required = entry
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if internal_name.is_empty() || target_context_id.is_empty() {
            continue;
        }
        let active = get_context(child, internal_name);
        let history = archived_history(child, internal_name);
        if active.is_empty() && history.is_empty() {
            if required {
                return Err(format!(
                    "{owner}: required message context '{internal_name}' not found"
                ));
            }
            continue;
        }
        if message_output_is_append(entry) {
            if !active.is_empty() {
                append_context_delta(parent, target_context_id, active);
            }
        } else if !active.is_empty() {
            register_context(parent, target_context_id, active);
        }
        if !history.is_empty() {
            merge_archived_history(parent, target_context_id, history);
        }
        written += 1;
    }
    Ok(written)
}

/// Resolve the source and target message contexts for the context
/// processor shells, covering local operations and service-backed fold.
/// Both fall back to the default context; a blank target follows the source.
pub fn resolve_source_target(config: &Value, default: &str) -> (String, String) {
    let source = config
        .get("source_context")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default)
        .to_string();
    let target = config
        .get("target_context")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&source)
        .to_string();
    (source, target)
}

/// Snapshot the explicit branch message export: active views keyed by
/// normalized context id plus archived histories keyed the same way.
/// Values are raw message-array JSON; corrupted entries are carried
/// verbatim so the consumer can degrade loudly instead of dropping
/// silently at the boundary.
pub fn snapshot_branch_messages(
    variables: &DashMap<String, Value>,
) -> (
    std::collections::HashMap<String, Value>,
    std::collections::HashMap<String, Value>,
) {
    let mut contexts = std::collections::HashMap::new();
    let mut histories = std::collections::HashMap::new();
    for entry in variables.iter() {
        if let Some(context_id) = entry.key().strip_prefix(CONTEXT_PREFIX) {
            contexts.insert(context_id.to_string(), entry.value().clone());
        } else if let Some(context_id) = entry.key().strip_prefix(CONTEXT_HISTORY_PREFIX) {
            histories.insert(context_id.to_string(), entry.value().clone());
        }
    }
    (contexts, histories)
}

/// Merge incoming archived messages into a context's archived history,
/// deduplicated by message id and preserving first-seen order.
pub fn merge_archived_history(
    variables: &DashMap<String, Value>,
    context_id: &str,
    incoming: Vec<Message>,
) {
    if incoming.is_empty() {
        return;
    }
    ensure_seq_for_messages(variables, context_id, &incoming);
    let mut history = archived_history(variables, context_id);
    let mut known: std::collections::HashSet<String> =
        history.iter().map(|m| m.id.clone()).collect();
    let mut changed = false;
    for message in incoming {
        if known.insert(message.id.clone()) {
            history.push(message);
            changed = true;
        }
    }
    if changed {
        if let Ok(value) = serde_json::to_value(&history) {
            variables.insert(history_key(context_id), value);
        }
        mark_compaction_dirty(variables, context_id);
    }
}

/// Seed a child scope from the parent's message contexts (`message_inputs`
/// mapping: `{ source_context_id, internal_name, required, default_messages }`).
/// Each entry copies the parent's active view into the child's named context
/// and merges the parent's archived history alongside it (a history-only source
/// still contributes its archive, so cross-scope handover stays lossless).
/// Entries missing from the parent fall back to `default_messages` when present,
/// otherwise they are skipped unless required, in which case the first missing
/// required entry fails the seeding. Returns the number of seeded contexts.
pub fn seed_message_inputs(
    parent: &DashMap<String, Value>,
    child: &DashMap<String, Value>,
    mappings: &Value,
    owner: &str,
) -> Result<usize, String> {
    let Some(entries) = mappings.as_array() else {
        return Ok(0);
    };
    let mut seeded = 0;
    for entry in entries {
        let source_context_id = entry
            .get("source_context_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let internal_name = entry
            .get("internal_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let required = entry
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if source_context_id.is_empty() || internal_name.is_empty() {
            continue;
        }
        let active = get_context(parent, source_context_id);
        let history = archived_history(parent, source_context_id);
        if active.is_empty() && history.is_empty() {
            if let Some(defaults) = entry
                .get("default_messages")
                .and_then(|v| serde_json::from_value::<Vec<Message>>(v.clone()).ok())
                .filter(|defaults| !defaults.is_empty())
            {
                register_context(child, internal_name, defaults);
                seeded += 1;
                continue;
            }
            if required {
                return Err(format!(
                    "{owner}: required message context '{source_context_id}' not found"
                ));
            }
            continue;
        }
        // Register first so the target's previous active view is archived
        // before the source history merges in.
        if !active.is_empty() {
            register_context(child, internal_name, active);
        }
        if !history.is_empty() {
            merge_archived_history(child, internal_name, history);
        }
        seeded += 1;
    }
    Ok(seeded)
}

/// Whether a named context has been registered (even when empty).
pub fn has_context(variables: &DashMap<String, Value>, context_id: &str) -> bool {
    variables.contains_key(&context_key(context_id))
}

/// Observability helper: current projection estimate of a named array.
/// Computed on demand via `stable_projection`; never read for a budget
/// decision (decisions rescan the projection at the call site). The ledger
/// estimate is retained only as a cached observability field.
pub fn ledger_estimated_tokens(variables: &DashMap<String, Value>, context_id: &str) -> u64 {
    wf_execution_shared::stable_projection(
        &get_context(variables, context_id),
        &context_estimator(variables, context_id),
    )
}

/// Decision track: current version of a named array (0 when not tracked).
pub fn array_version(variables: &DashMap<String, Value>, context_id: &str) -> u64 {
    ledger(variables).version(&normalize_id(context_id))
}

/// Decision track: message count recorded for a named array.
pub fn ledger_message_count(variables: &DashMap<String, Value>, context_id: &str) -> usize {
    ledger(variables).message_count(&normalize_id(context_id))
}

/// Single-shot compression guard: may a request be emitted for the array at
/// `version`? False when the same version was already announced. Delegates to
/// the shared array guard so the variable map and the session agree.
pub fn should_emit_compression(
    variables: &DashMap<String, Value>,
    context_id: &str,
    version: u64,
) -> bool {
    wf_execution_shared::context_store::array_should_emit(
        &ledger(variables),
        &normalize_id(context_id),
        version,
    )
}

/// Record that a compression request was emitted for the array at `version`.
pub fn mark_compression_emitted(
    variables: &DashMap<String, Value>,
    context_id: &str,
    version: u64,
) {
    let mut stored = ledger(variables);
    wf_execution_shared::context_store::array_mark_emitted(
        &mut stored,
        &normalize_id(context_id),
        version,
    );
    store_ledger(variables, &stored);
}

fn anchor_key(context_id: &str) -> String {
    format!("{}{}", ANCHOR_PREFIX, normalize_id(context_id))
}

fn compaction_key(context_id: &str) -> String {
    format!("{}{}", COMPACTION_PREFIX, normalize_id(context_id))
}

fn seq_key(context_id: &str) -> String {
    format!("{}{}", SEQ_PREFIX, normalize_id(context_id))
}

/// Load the compaction bookkeeping of one named array, default when absent.
pub fn compaction_state(
    variables: &DashMap<String, Value>,
    context_id: &str,
) -> wf_types::message::CompactionState {
    variables
        .get(&compaction_key(context_id))
        .and_then(|entry| {
            serde_json::from_value::<wf_types::message::CompactionState>(entry.clone()).ok()
        })
        .unwrap_or_default()
}

fn store_compaction_state(
    variables: &DashMap<String, Value>,
    context_id: &str,
    state: &wf_types::message::CompactionState,
) {
    if let Ok(value) = serde_json::to_value(state) {
        variables.insert(compaction_key(context_id), value);
    }
}

fn mark_compaction_dirty(variables: &DashMap<String, Value>, context_id: &str) {
    let mut state = compaction_state(variables, context_id);
    state.dirty = true;
    store_compaction_state(variables, context_id, &state);
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct SeqMap {
    #[serde(default)]
    next_seq: u64,
    #[serde(default)]
    map: std::collections::HashMap<String, u64>,
}

fn load_seq_map(variables: &DashMap<String, Value>, context_id: &str) -> SeqMap {
    variables
        .get(&seq_key(context_id))
        .and_then(|entry| serde_json::from_value::<SeqMap>(entry.clone()).ok())
        .unwrap_or_default()
}

fn store_seq_map(variables: &DashMap<String, Value>, context_id: &str, seq: &SeqMap) {
    if let Ok(value) = serde_json::to_value(seq) {
        variables.insert(seq_key(context_id), value);
    }
}

/// Assign stable sequence coordinates to every message id without one.
/// Coordinates are execution local and monotonic; branch seeding allocates
/// fresh coordinates in the child so plan slicing stays valid per array.
pub fn ensure_seq_for_messages(
    variables: &DashMap<String, Value>,
    context_id: &str,
    messages: &[wf_types::message::Message],
) {
    if messages.is_empty() {
        return;
    }
    let mut seq = load_seq_map(variables, context_id);
    let mut changed = false;
    for message in messages {
        if !seq.map.contains_key(&message.id) {
            seq.map.insert(message.id.clone(), seq.next_seq);
            seq.next_seq = seq.next_seq.saturating_add(1);
            changed = true;
        }
    }
    if changed {
        store_seq_map(variables, context_id, &seq);
    }
}

/// Full lossless history plus the aligned sequence coordinates in history
/// order. Missing coordinates are allocated on demand so arrays created
/// before sequencing still converge to a valid table.
pub fn history_with_seqs(
    variables: &DashMap<String, Value>,
    context_id: &str,
) -> (Vec<wf_types::message::Message>, Vec<u64>) {
    let history = get_context_history(variables, context_id);
    ensure_seq_for_messages(variables, context_id, &history);
    let seq = load_seq_map(variables, context_id);
    let mut seqs = Vec::with_capacity(history.len());
    for message in &history {
        seqs.push(seq.map.get(&message.id).copied().unwrap_or(0));
    }
    (history, seqs)
}

/// Sequence coordinates of the active view in active order.
pub fn active_seqs(variables: &DashMap<String, Value>, context_id: &str) -> Vec<u64> {
    let active = get_context(variables, context_id);
    ensure_seq_for_messages(variables, context_id, &active);
    let seq = load_seq_map(variables, context_id);
    active
        .iter()
        .map(|m| seq.map.get(&m.id).copied().unwrap_or(0))
        .collect()
}

/// Estimator frozen for one named array, derived from the config the
/// last window establishment stored in its compaction state (`None`
/// config means the built-in coefficient estimator). Every count on
/// this array — ledger increments, block sizes, hot estimates, plans —
/// measures on this one scale.
pub fn context_estimator(
    variables: &DashMap<String, Value>,
    context_id: &str,
) -> wf_llm::TokenEstimator {
    compaction_state(variables, context_id)
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default()
}

/// Freeze `config` as the estimator scale of one named array. Called
/// when the array's window is established from a node request: a changed
/// config (model switch at a round boundary) synchronously recomputes
/// block sizes, the hot estimate and the ledger estimate from the stored
/// messages, so persisted sizes never survive under the previous scale.
/// An unchanged config is a no-op.
pub fn freeze_context_estimator(
    variables: &DashMap<String, Value>,
    context_id: &str,
    config: Option<&wf_types::llm::TokenEstimationConfig>,
) {
    let mut state = compaction_state(variables, context_id);
    if state.token_estimation.as_ref() == config {
        return;
    }
    state.token_estimation = config.cloned();
    let estimator = config
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    let (history, seqs) = history_with_seqs(variables, context_id);
    wf_execution_shared::recompute_block_sizes(&mut state, &history, &seqs, &estimator);
    let active = get_context(variables, context_id);
    state.hot_tokens = wf_execution_shared::stable_projection(&active, &estimator);
    store_compaction_state(variables, context_id, &state);
    let mut stored = ledger(variables);
    if stored.entries.contains_key(&normalize_id(context_id)) {
        stored.recompute(
            &normalize_id(context_id),
            wf_llm::count::estimate_messages_with(&active, &estimator) as u64,
            active.len(),
        );
        store_ledger(variables, &stored);
    }
}

/// Derive the model window backing the thresholds from the execution
/// context budget. The budget is the window share reserved for one request
/// input, so the inverse recovers the window. Zero stays zero meaning the
/// window is unknown and the block table must not sync.
pub fn window_for_limit(context_limit: u64) -> u64 {
    if context_limit == 0 {
        return 0;
    }
    (context_limit as u128 * 100 / wf_execution_shared::CONTEXT_BUDGET_PERCENT as u128) as u64
}

/// Install the window and its derived thresholds when they changed.
pub fn ensure_compaction_window(
    variables: &DashMap<String, Value>,
    context_id: &str,
    window_tokens: u64,
    limits: &wf_types::config::limits::CompactionLimits,
) {
    if window_tokens == 0 {
        return;
    }
    let mut state = compaction_state(variables, context_id);
    if state.window_tokens != window_tokens {
        state.window_tokens = window_tokens;
        state.thresholds =
            wf_execution_shared::resolve_compaction_thresholds(window_tokens, limits);
        state.dirty = true;
        store_compaction_state(variables, context_id, &state);
    }
}

/// Sync the trailing history into the layered block table and refresh the
/// cached hot estimate from the active projection. Unknown windows skip
/// the sync and keep threshold gating with the stateless plan only.
pub fn sync_array_blocks(
    variables: &DashMap<String, Value>,
    context_id: &str,
    window_tokens: u64,
    limits: &wf_types::config::limits::CompactionLimits,
) {
    if window_tokens == 0 {
        return;
    }
    ensure_compaction_window(variables, context_id, window_tokens, limits);
    let single = wf_execution_shared::is_single_summary_strategy(
        &wf_execution_shared::compaction_strategy_name(limits),
    );
    if single {
        return;
    }
    let (history, seqs) = history_with_seqs(variables, context_id);
    if history.is_empty() {
        return;
    }
    let mut state = compaction_state(variables, context_id);
    let estimator = state
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    wf_execution_shared::sync_blocks(&mut state, &history, &seqs, &estimator);
    let active = get_context(variables, context_id);
    state.hot_tokens = wf_execution_shared::stable_projection(&active, &estimator);
    state.dirty = false;
    store_compaction_state(variables, context_id, &state);
}

/// Build a synthetic compacted view covering the active messages in active
/// order so the shared block planner can map snapshot indices to history
/// coordinates. Summaries resolve by id, contiguous raw tails collapse to
/// one range per run.
pub fn synthetic_view_for_active(
    active: &[wf_types::message::Message],
    active_seq_list: &[u64],
    state: &wf_types::message::CompactionState,
) -> wf_types::message::MessageView {
    use wf_types::message::{MessageView, ViewSegment};
    if active.is_empty() {
        return MessageView::Full;
    }
    let summaries: std::collections::HashSet<&str> = state
        .blocks
        .iter()
        .filter(|b| b.active && !b.summary_message_id.is_empty())
        .map(|b| b.summary_message_id.as_str())
        .collect();
    let mut segments = Vec::new();
    let mut range_start: Option<u64> = None;
    let mut range_end: u64 = 0;
    let flush_range = |start: &mut Option<u64>, end: u64, out: &mut Vec<ViewSegment>| {
        if let Some(s) = start.take() {
            out.push(ViewSegment::Range {
                start_seq: s,
                end_seq: end,
            });
        }
    };
    for (message, seq) in active.iter().zip(active_seq_list.iter()) {
        if summaries.contains(message.id.as_str()) {
            flush_range(&mut range_start, range_end, &mut segments);
            segments.push(ViewSegment::Summary {
                message_id: message.id.clone(),
            });
        } else {
            match range_start {
                Some(s) if range_end.saturating_add(1) == *seq => {
                    range_end = *seq;
                    let _ = s;
                }
                Some(_) => {
                    flush_range(&mut range_start, range_end, &mut segments);
                    range_start = Some(*seq);
                    range_end = *seq;
                }
                None => {
                    range_start = Some(*seq);
                    range_end = *seq;
                }
            }
        }
    }
    flush_range(&mut range_start, range_end, &mut segments);
    if segments.is_empty() {
        return MessageView::Full;
    }
    MessageView::Compacted { segments }
}

/// All named array ids currently stored in the variable map.
pub fn list_context_ids(variables: &DashMap<String, Value>) -> Vec<String> {
    let mut ids = Vec::new();
    for entry in variables.iter() {
        if let Some(id) = entry.key().strip_prefix(CONTEXT_PREFIX) {
            if !id.is_empty() {
                ids.push(id.to_string());
            }
        }
    }
    ids.sort();
    ids
}

/// Record the pending plan emitted for one array version.
pub fn set_pending_compaction(
    variables: &DashMap<String, Value>,
    context_id: &str,
    plan: Vec<wf_types::message::CompactionPlanItem>,
    drops: Vec<String>,
) {
    let mut state = compaction_state(variables, context_id);
    state.pending_plan = plan;
    state.pending_drops = drops;
    store_compaction_state(variables, context_id, &state);
}

/// Drop a pending plan without applying it.
pub fn clear_pending_compaction(variables: &DashMap<String, Value>, context_id: &str) {
    let mut state = compaction_state(variables, context_id);
    if state.pending_plan.is_empty() && state.pending_drops.is_empty() {
        return;
    }
    state.pending_plan.clear();
    state.pending_drops.clear();
    store_compaction_state(variables, context_id, &state);
}

/// Apply one aggregated block result to the stored table. Plan-mode
/// completions transition the planned blocks, deactivate the planned drops
/// and prune dead weight so the next round can compress and discard again.
/// Legacy completions with no block outcomes only clear the pending copy.
/// Returns whether the stored table changed.
pub fn apply_block_outcomes(
    variables: &DashMap<String, Value>,
    context_id: &str,
    outcomes: &[wf_types::message::BlockOutcome],
    limits: &wf_types::config::limits::CompactionLimits,
) -> bool {
    let mut state = compaction_state(variables, context_id);
    let estimator = state
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    if state.pending_plan.is_empty() && state.pending_drops.is_empty() {
        return false;
    }
    if !outcomes.is_empty()
        && !wf_execution_shared::outcomes_match_plan(outcomes, &state.pending_plan)
    {
        state.pending_plan.clear();
        state.pending_drops.clear();
        store_compaction_state(variables, context_id, &state);
        return true;
    }
    if outcomes.is_empty() {
        let drops = std::mem::take(&mut state.pending_drops);
        state.pending_plan.clear();
        for block_id in &drops {
            if let Some(block) = state.active_block_mut(block_id) {
                block.active = false;
            }
        }
        state.blocks.retain(|b| b.active);
        let active = get_context(variables, context_id);
        state.hot_tokens = wf_execution_shared::stable_projection(&active, &estimator);
        state.dirty = false;
        store_compaction_state(variables, context_id, &state);
        return true;
    }
    let pending = std::mem::take(&mut state.pending_plan);
    let drops = std::mem::take(&mut state.pending_drops);
    let k_repress = limits
        .k_repress
        .unwrap_or(wf_execution_shared::K_REPRESS_DEFAULT);
    let now = wf_common::now();
    let active = get_context(variables, context_id);
    let summaries: std::collections::HashMap<&str, &wf_types::message::Message> =
        active.iter().map(|m| (m.id.as_str(), m)).collect();
    for outcome in outcomes {
        if !pending.iter().any(|item| item.block_id == outcome.block_id) {
            continue;
        }
        let depth = pending
            .iter()
            .find(|item| item.block_id == outcome.block_id)
            .map(|item| item.depth)
            .unwrap_or(0);
        let Some(block) = state.active_block_mut(&outcome.block_id) else {
            continue;
        };
        if depth > 0 {
            block.repress_count = block.repress_count.saturating_add(1);
        }
        block.summary_message_id = outcome.summary_message_id.clone();
        block.state = if block.repress_count >= k_repress {
            wf_types::message::BlockState::Sealed
        } else {
            wf_types::message::BlockState::Compressed
        };
        block.compressed_at = Some(now);
        if let Some(summary) = summaries.get(outcome.summary_message_id.as_str()) {
            block.size_tokens =
                wf_llm::count::estimate_message_tokens_with(summary, &estimator) as u64;
        }
    }
    for block_id in &drops {
        if let Some(block) = state.active_block_mut(block_id) {
            block.active = false;
        }
    }
    state.blocks.retain(|b| b.active);
    let refreshed = get_context(variables, context_id);
    state.hot_tokens = wf_execution_shared::stable_projection(&refreshed, &estimator);
    state.dirty = false;
    store_compaction_state(variables, context_id, &state);
    true
}

/// Apply one engine destructive replacement to a named array and record it
/// as an automatic fold segment: the interval is snapped to the live fold
/// table, absorbed segments are pruned, and the active array is rebuilt in
/// interval order from the full history plus the new auto segment. Mirrors
/// the agent session write-back so both hosts project identically.
///
/// Returns the absorbed segment ids, or `None` when a settled segment
/// already covers the interval and the replacement is rejected.
pub fn apply_engine_replacement(
    variables: &DashMap<String, Value>,
    context_id: &str,
    replacement: &wf_execution_shared::Replacement,
) -> Option<Vec<String>> {
    use wf_types::message::anchors::{Anchor, AnchorPosition};
    // Normalize the engine interval against the live fold table, sharing
    // the agent classification: absorb straddlers, reject covering writes.
    let snap = wf_types::message::anchors::snap_fold_interval(
        &context_anchors(variables, context_id),
        replacement.start_seq,
        replacement.end_seq,
    );
    if !snap.covering.is_empty() {
        tracing::warn!(
            context_id = %context_id,
            start_seq = replacement.start_seq,
            end_seq = replacement.end_seq,
            covering = ?snap.covering,
            "replacement interval is covered by settled fold segments; rejected"
        );
        return None;
    }
    let (start_seq, end_seq) = (snap.start_seq, snap.end_seq);
    // Deactivate blocks overlapping the snapped interval, mirroring the
    // agent write-back so one interval is never represented twice.
    let mut state = compaction_state(variables, context_id);
    for block in state.blocks.iter_mut() {
        if !block.active {
            continue;
        }
        let overlaps = block
            .spans
            .iter()
            .any(|span| start_seq <= span.end && span.start <= end_seq);
        if overlaps {
            block.active = false;
        }
    }
    state.blocks.retain(|block| block.active);
    store_compaction_state(variables, context_id, &state);
    // Mint the auto segment and bind the summary to it before rebuilding,
    // following the manual anchor path: the fresh summary is spliced in
    // for its anchor instead of resolved from history.
    let anchor_id = wf_common::generate_id();
    let mut summary = replacement.summary.clone();
    summary.metadata = Some(std::collections::HashMap::from([(
        ANCHOR_ID_METADATA_KEY.to_string(),
        serde_json::Value::String(anchor_id.clone()),
    )]));
    let summary_text = wf_types::message::text_of_content(&summary.content);
    let mut anchors = context_anchors(variables, context_id);
    anchors.retain(|anchor| !snap.absorbed.iter().any(|id| id == &anchor.id));
    anchors.push(Anchor {
        id: anchor_id,
        position: AnchorPosition::SeqRange { start_seq, end_seq },
        summary: summary_text,
        author: "system".to_string(),
        created_at: wf_common::now(),
        origin: wf_types::message::anchors::AnchorOrigin::Auto,
    });
    store_context_anchors(variables, context_id, &anchors);
    let (history, seqs) = history_with_seqs(variables, context_id);
    register_context(
        variables,
        context_id,
        rebuilt_active(&history, &seqs, &anchors, Some(summary)),
    );
    let mut state = compaction_state(variables, context_id);
    state
        .replacement_archives
        .push((start_seq, end_seq, replacement.archive_ref.clone()));
    state.pending_plan.clear();
    state.pending_drops.clear();
    let refreshed = get_context(variables, context_id);
    let estimator = state
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    state.hot_tokens = wf_execution_shared::stable_projection(&refreshed, &estimator);
    state.dirty = false;
    store_compaction_state(variables, context_id, &state);
    Some(snap.absorbed)
}

/// Deactivate the oldest active block and prune its summary from the
/// active view so the hot projection shrinks. Returns whether a block
/// was dropped.
pub fn drop_oldest_active_block(variables: &DashMap<String, Value>, context_id: &str) -> bool {
    let mut state = compaction_state(variables, context_id);
    let oldest = state
        .blocks
        .iter()
        .find(|b| b.active)
        .map(|b| b.block_id.clone());
    let Some(block_id) = oldest else {
        return false;
    };
    let summary_id = state
        .active_block(&block_id)
        .map(|b| b.summary_message_id.clone())
        .unwrap_or_default();
    if let Some(block) = state.active_block_mut(&block_id) {
        block.active = false;
    }
    state.blocks.retain(|b| b.active);
    state.pending_plan.clear();
    state.pending_drops.clear();
    store_compaction_state(variables, context_id, &state);
    if !summary_id.is_empty() {
        let active = get_context(variables, context_id);
        if active.iter().any(|m| m.id == summary_id) {
            let pruned: Vec<wf_types::message::Message> =
                active.into_iter().filter(|m| m.id != summary_id).collect();
            register_context(variables, context_id, pruned);
        }
    }
    let refreshed = get_context(variables, context_id);
    let mut state = compaction_state(variables, context_id);
    let estimator = state
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    state.hot_tokens = wf_execution_shared::stable_projection(&refreshed, &estimator);
    state.dirty = false;
    store_compaction_state(variables, context_id, &state);
    true
}

/// Rebuild the block bookkeeping after a branch truncation. Thin wrapper
/// over the shared rebuild so workflow branches share the agent wording.
pub fn rebuild_after_truncate(
    variables: &DashMap<String, Value>,
    context_id: &str,
    history: &[wf_types::message::Message],
    seqs: &[u64],
) {
    let mut state = compaction_state(variables, context_id);
    wf_execution_shared::rebuild_after_truncate(&mut state, history, seqs);
    store_compaction_state(variables, context_id, &state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use wf_types::message::{MessageContentValue, MessageRole};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn msg(role: MessageRole, text: &str) -> Message {
        Message {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed).to_string(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn context_roundtrip() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "hi")]);
        assert!(has_context(&vars, "chat"));
        let ctx = get_context(&vars, "chat");
        assert_eq!(ctx.len(), 1);
        assert_eq!(ctx[0].role, MessageRole::User);

        register_context(&vars, "chat", vec![msg(MessageRole::Assistant, "yo")]);
        // The active view is the newly registered content...
        assert_eq!(get_context(&vars, "chat").len(), 1);
        assert_eq!(get_context(&vars, "chat")[0].role, MessageRole::Assistant);
        // ...the archive holds the superseded message...
        let archived = archived_history(&vars, "chat");
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].role, MessageRole::User);
        // ...and the full history merges both sides.
        let history = get_context_history(&vars, "chat");
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn register_context_archives_history_append_only() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "first")]);
        register_context(&vars, "chat", vec![msg(MessageRole::Assistant, "summary")]);
        append_context(&vars, "chat", vec![msg(MessageRole::User, "second")]);
        register_context(
            &vars,
            "chat",
            vec![msg(MessageRole::Assistant, "summary-2")],
        );

        // Active view holds only the latest registration.
        assert_eq!(get_context(&vars, "chat").len(), 1);
        // Archive holds every earlier active message, deduplicated by id.
        let archived = archived_history(&vars, "chat");
        assert_eq!(archived.len(), 3, "first + summary + second archived");
        // Full history merges the archive with the active view.
        let history = get_context_history(&vars, "chat");
        assert_eq!(history.len(), 4);
        let texts: Vec<&str> = history
            .iter()
            .filter_map(|m| match &m.content {
                MessageContentValue::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"first"));
        assert!(texts.contains(&"summary"));
        assert!(texts.contains(&"second"));
        assert!(texts.contains(&"summary-2"));
    }

    #[test]
    fn restore_full_history_undoes_view_switch_at_zero_cost() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "first")]);
        append_context(&vars, "chat", vec![msg(MessageRole::User, "second")]);
        register_context(&vars, "chat", vec![msg(MessageRole::Assistant, "summary")]);
        assert_eq!(get_context(&vars, "chat").len(), 1);

        restore_full_history(&vars, "chat");

        let view = get_context(&vars, "chat");
        assert_eq!(view.len(), 3);
        assert_eq!(get_context_history(&vars, "chat").len(), 3);
    }

    #[test]
    fn default_context_fallback() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "", vec![msg(MessageRole::User, "hi")]);
        assert!(has_context(&vars, DEFAULT_CONTEXT_ID));
        assert_eq!(get_context(&vars, "current").len(), 1);
        assert_eq!(get_context(&vars, "missing").len(), 0);
    }

    #[test]
    fn ledger_accumulates_on_append() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "hello")]);
        append_context(&vars, "chat", vec![msg(MessageRole::User, "world")]);
        // Two appends, two version bumps, estimate covers both messages.
        assert_eq!(array_version(&vars, "chat"), 2);
        assert!(ledger_estimated_tokens(&vars, "chat") > 0);
        assert_eq!(ledger_message_count(&vars, "chat"), 2);
    }

    #[test]
    fn ledger_replacement_refreshes_cache_at_write_time() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "hello world")]);
        let version_before = array_version(&vars, "chat");

        // Replace with a single short message: version bump invalidates
        // stale guards; the projection estimate is computed on demand.
        register_context(&vars, "chat", vec![msg(MessageRole::Assistant, "ok")]);
        assert!(array_version(&vars, "chat") > version_before);
        assert_eq!(get_context(&vars, "chat").len(), 1);
        assert!(ledger_estimated_tokens(&vars, "chat") > 0);
    }

    #[test]
    fn seed_message_inputs_copies_active_and_history() {
        let parent = Arc::new(DashMap::new());
        append_context(&parent, "chat", vec![msg(MessageRole::User, "hi")]);
        register_context(&parent, "chat", vec![msg(MessageRole::Assistant, "yo")]);
        // Parent now holds one archived and one active message.
        assert_eq!(archived_history(&parent, "chat").len(), 1);
        assert_eq!(get_context(&parent, "chat").len(), 1);

        let child = Arc::new(DashMap::new());
        let seeded = seed_message_inputs(
            &parent,
            &child,
            &serde_json::json!([
                {"source_context_id": "chat", "internal_name": "seeded"},
                {"source_context_id": "absent", "internal_name": "skipped"},
                {"source_context_id": "", "internal_name": "skipped-too"}
            ]),
            "FORK node 'f'",
        )
        .expect("optional missing entries are skipped");
        assert_eq!(seeded, 1);
        assert_eq!(get_context(&child, "seeded").len(), 1);
        assert_eq!(archived_history(&child, "seeded").len(), 1);
        assert!(!has_context(&child, "skipped"));
    }

    #[test]
    fn seed_message_inputs_required_missing_fails() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let err = seed_message_inputs(
            &parent,
            &child,
            &serde_json::json!([
                {"source_context_id": "chat", "internal_name": "seeded", "required": true}
            ]),
            "FORK node 'f'",
        )
        .expect_err("missing required context must fail");
        assert!(err.contains("chat"), "{err}");
    }

    #[test]
    fn output_mode_parses_append_case_insensitively() {
        assert!(message_output_is_append(
            &serde_json::json!({"output_mode": "append"})
        ));
        assert!(message_output_is_append(
            &serde_json::json!({"output_mode": "Append"})
        ));
        assert!(!message_output_is_append(
            &serde_json::json!({"output_mode": "replace"})
        ));
        assert!(!message_output_is_append(&serde_json::json!({})));
        assert!(config_output_is_replace(
            &serde_json::json!({"output_mode": "replace"})
        ));
        assert!(!config_output_is_replace(
            &serde_json::json!({"output_mode": "append"})
        ));
        assert!(!message_input_includes_history(&serde_json::json!({})));
        assert!(message_input_includes_history(
            &serde_json::json!({"include_history": true})
        ));
        assert!(config_includes_history(
            &serde_json::json!({"include_history": true})
        ));
    }

    #[test]
    fn selected_write_keeps_appended_rounds_in_active_view() {
        let vars = Arc::new(DashMap::new());
        write_context_selected(&vars, "chat", vec![msg(MessageRole::User, "first")], false);
        write_context_selected(&vars, "chat", vec![msg(MessageRole::User, "second")], true);
        assert_eq!(get_context(&vars, "chat").len(), 2);
        write_context_selected(&vars, "chat", vec![msg(MessageRole::User, "third")], false);
        assert_eq!(get_context(&vars, "chat").len(), 1);
        assert_eq!(get_context_history(&vars, "chat").len(), 3);
        assert_eq!(get_context_selected(&vars, "chat", true).len(), 3);
        assert_eq!(get_context_selected(&vars, "chat", false).len(), 1);
    }

    #[test]
    fn delta_append_skips_already_present_messages() {
        let vars = Arc::new(DashMap::new());
        let first = msg(MessageRole::User, "first");
        let second = msg(MessageRole::User, "second");
        write_context_selected(&vars, "chat", vec![first.clone()], true);
        // Re-exporting the full conversation (seeded prefix plus new turn)
        // only adds the genuinely new message.
        write_context_selected(&vars, "chat", vec![first.clone(), second.clone()], true);
        assert_eq!(get_context(&vars, "chat").len(), 2);
        // A pure duplicate export is a no-op.
        write_context_selected(&vars, "chat", vec![first.clone(), second.clone()], true);
        assert_eq!(get_context(&vars, "chat").len(), 2);
        assert_eq!(get_context_history(&vars, "chat").len(), 2);
    }

    #[test]
    fn message_outputs_round_trip_between_scopes() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let seed = msg(MessageRole::User, "task");
        append_context(&parent, "outer", vec![seed.clone()]);
        let inputs = serde_json::json!([{
            "source_context_id": "outer",
            "internal_name": "inner",
        }]);
        seed_message_inputs(&parent, &child, &inputs, "owner").expect("seed");
        assert_eq!(get_context(&child, "inner").len(), 1);
        let reply = msg(MessageRole::Assistant, "done");
        append_context(&child, "inner", vec![reply.clone()]);
        let outputs = serde_json::json!([{
            "internal_name": "inner",
            "target_context_id": "outer",
        }]);
        apply_message_outputs(&child, &parent, &outputs, "owner").expect("write back");
        let history = get_context_history(&parent, "outer");
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn compression_guard_is_version_keyed() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "chat", vec![msg(MessageRole::User, "hi")]);
        let v1 = array_version(&vars, "chat");
        assert!(should_emit_compression(&vars, "chat", v1));
        mark_compression_emitted(&vars, "chat", v1);
        assert!(!should_emit_compression(&vars, "chat", v1));

        // A version change re-arms the guard.
        append_context(&vars, "chat", vec![msg(MessageRole::User, "more")]);
        let v2 = array_version(&vars, "chat");
        assert!(should_emit_compression(&vars, "chat", v2));
    }

    #[test]
    fn delta_append_treats_empty_ids_as_new() {
        let vars = Arc::new(DashMap::new());
        let mut first = msg(MessageRole::User, "same");
        first.id.clear();
        let mut second = msg(MessageRole::User, "same");
        second.id.clear();
        append_context_delta(&vars, "chat", vec![first]);
        append_context_delta(&vars, "chat", vec![second]);
        assert_eq!(get_context(&vars, "chat").len(), 2);
    }

    #[test]
    fn delta_append_pure_duplicate_leaves_ledger_untouched() {
        let vars = Arc::new(DashMap::new());
        let first = msg(MessageRole::User, "first");
        append_context_delta(&vars, "chat", vec![first.clone()]);
        let version = array_version(&vars, "chat");
        let count = ledger_message_count(&vars, "chat");
        append_context_delta(&vars, "chat", vec![first]);
        assert_eq!(array_version(&vars, "chat"), version);
        assert_eq!(ledger_message_count(&vars, "chat"), count);
    }

    #[test]
    fn seed_message_inputs_uses_default_messages_when_source_missing() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let seeded = seed_message_inputs(
            &parent,
            &child,
            &serde_json::json!([{
                "source_context_id": "absent",
                "internal_name": "seeded",
                "default_messages": [{
                    "id": "d1", "role": "user",
                    "content": "fallback", "timestamp": 0
                }]
            }]),
            "FORK node 'f'",
        )
        .expect("defaults satisfy a missing source");
        assert_eq!(seeded, 1);
        let active = get_context(&child, "seeded");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "d1");
    }

    #[test]
    fn seed_message_inputs_required_missing_without_defaults_fails() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let err = seed_message_inputs(
            &parent,
            &child,
            &serde_json::json!([{
                "source_context_id": "absent",
                "internal_name": "seeded",
                "required": true,
                "default_messages": []
            }]),
            "SYNC node 's'",
        )
        .expect_err("empty defaults do not satisfy a required source");
        assert!(err.contains("absent"), "{err}");
    }

    #[test]
    fn apply_message_outputs_append_accumulates_incrementally() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let seed = msg(MessageRole::User, "task");
        append_context(&parent, "outer", vec![seed.clone()]);
        seed_message_inputs(
            &parent,
            &child,
            &serde_json::json!([{
                "source_context_id": "outer",
                "internal_name": "inner"
            }]),
            "owner",
        )
        .expect("seed");
        let reply = msg(MessageRole::Assistant, "done");
        append_context(&child, "inner", vec![reply.clone()]);
        let outputs = serde_json::json!([{
            "internal_name": "inner",
            "target_context_id": "outer",
            "output_mode": "append"
        }]);
        apply_message_outputs(&child, &parent, &outputs, "owner").expect("append back");
        let active = get_context(&parent, "outer");
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].id, seed.id);
        assert_eq!(active[1].id, reply.id);
    }

    #[test]
    fn apply_message_outputs_required_missing_fails() {
        let parent = Arc::new(DashMap::new());
        let child = Arc::new(DashMap::new());
        let err = apply_message_outputs(
            &child,
            &parent,
            &serde_json::json!([{
                "internal_name": "inner",
                "target_context_id": "outer",
                "required": true
            }]),
            "SUBGRAPH node 's'",
        )
        .expect_err("missing required child context must fail");
        assert!(err.contains("inner"), "{err}");
    }
}

/// Marker key on anchor summary messages, mapping them back to the anchor.
const ANCHOR_ID_METADATA_KEY: &str = "anchor_id";

/// Manual folding anchors of one named array, oldest first.
pub fn context_anchors(
    variables: &DashMap<String, Value>,
    context_id: &str,
) -> Vec<wf_types::message::anchors::Anchor> {
    variables
        .get(&anchor_key(context_id))
        .and_then(|entry| serde_json::from_value(entry.clone()).ok())
        .unwrap_or_default()
}

fn store_context_anchors(
    variables: &DashMap<String, Value>,
    context_id: &str,
    anchors: &[wf_types::message::anchors::Anchor],
) {
    if let Ok(value) = serde_json::to_value(anchors) {
        variables.insert(anchor_key(context_id), value);
    }
}

/// Anchor the sequence range of one named array to a caller-written
/// summary. The range must exist in the full history, must not overlap an
/// existing anchor, and the summary must be non-empty: the system never
/// invents segment text. The summary joins the active array and the covered
/// prefix is replaced, so the model reads summaries plus the raw tail while
/// the archived history keeps every original message. Returns the anchor id.
pub fn anchor_context_range(
    variables: &DashMap<String, Value>,
    context_id: &str,
    start_seq: u64,
    end_seq: u64,
    summary: String,
    author: String,
) -> Result<String, String> {
    use wf_types::message::anchors::{Anchor, AnchorPosition};
    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err("anchor summary must not be empty".to_string());
    }
    if start_seq > end_seq {
        return Err("anchor range is inverted".to_string());
    }
    // Manual anchors share backpressure with automatic compaction: a still
    // anchored flight means its result is about to land, and this append
    // would bump the version and orphan it. Reject as busy so the caller
    // retries after settle; stale flights are left for the emitter paths.
    let version = ledger(variables).version(&normalize_id(context_id));
    if let Some(state_value) = variables
        .get(super::handler::llm::token_budget::TRACKER_STATE_KEY)
        .map(|entry| entry.clone())
    {
        if let Ok(state) =
            serde_json::from_value::<wf_execution_shared::TokenTrackerState>(state_value)
        {
            let anchored = state
                .compression_flights
                .get(&normalize_id(context_id))
                .is_some_and(|flight| wf_execution_shared::check_anchor(flight.version, version));
            if anchored {
                return Err(format!(
                    "compression flight already anchored at version {version}; retry after settle"
                ));
            }
        }
    }
    let (history, seqs) = history_with_seqs(variables, context_id);
    if !seqs.contains(&start_seq) || !seqs.contains(&end_seq) {
        return Err("anchor range is not an array sequence range".to_string());
    }
    let mut anchors = context_anchors(variables, context_id);
    for anchor in &anchors {
        if let Some((kept_start, kept_end)) = anchor.seq_range() {
            if start_seq <= kept_end && kept_start <= end_seq {
                return Err(format!(
                    "anchor range [{start_seq}, {end_seq}] overlaps anchor '{}'",
                    anchor.id
                ));
            }
        }
    }
    let anchor_id = wf_common::generate_id();
    let mut message = Message::system_text(summary.clone());
    message.metadata = Some(std::collections::HashMap::from([(
        ANCHOR_ID_METADATA_KEY.to_string(),
        serde_json::Value::String(anchor_id.clone()),
    )]));
    anchors.push(Anchor {
        id: anchor_id.clone(),
        position: AnchorPosition::SeqRange { start_seq, end_seq },
        summary,
        author,
        created_at: wf_common::now(),
        origin: wf_types::message::anchors::AnchorOrigin::Manual,
    });
    store_context_anchors(variables, context_id, &anchors);
    register_context(
        variables,
        context_id,
        rebuilt_active(&history, &seqs, &anchors, Some(message)),
    );
    Ok(anchor_id)
}

/// Drop one anchor of a named array. The summary message stays in history;
/// the projection falls back to the raw range. Returns whether an anchor
/// was removed.
pub fn remove_context_anchor(
    variables: &DashMap<String, Value>,
    context_id: &str,
    anchor_id: &str,
) -> bool {
    let mut anchors = context_anchors(variables, context_id);
    let before = anchors.len();
    anchors.retain(|anchor| anchor.id != anchor_id);
    if anchors.len() == before {
        return false;
    }
    store_context_anchors(variables, context_id, &anchors);
    let (history, seqs) = history_with_seqs(variables, context_id);
    register_context(
        variables,
        context_id,
        rebuilt_active(&history, &seqs, &anchors, None),
    );
    true
}

/// Rebuild the active array from the full history plus all anchors: one
/// caller-written summary per covered range in range order, then the raw
/// tail. Gaps between segments fall back to raw ranges, so a lost summary
/// can hide nothing. A fresh summary message (anchor creation) is spliced
/// in for its anchor instead of resolved from history.
fn rebuilt_active(
    history: &[Message],
    seqs: &[u64],
    anchors: &[wf_types::message::anchors::Anchor],
    fresh_summary: Option<Message>,
) -> Vec<Message> {
    use wf_types::message::anchors::AnchorPosition;
    let Some(&latest) = seqs.iter().max() else {
        return Vec::new();
    };
    let first = seqs.iter().min().copied().unwrap_or(0);
    let summary_id_of = |anchor_id: &str| -> Option<Message> {
        if let Some(fresh) = fresh_summary.as_ref() {
            let marked = fresh
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get(ANCHOR_ID_METADATA_KEY))
                .and_then(|value| value.as_str())
                == Some(anchor_id);
            if marked {
                return Some(fresh.clone());
            }
        }
        history.iter().find_map(|message| {
            let marked = message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get(ANCHOR_ID_METADATA_KEY))
                .and_then(|value| value.as_str())
                == Some(anchor_id);
            marked.then(|| message.clone())
        })
    };
    let mut ordered: Vec<(u64, u64, String)> = Vec::new();
    for anchor in anchors {
        if let AnchorPosition::SeqRange { start_seq, end_seq } = &anchor.position {
            ordered.push((*start_seq, *end_seq, anchor.id.clone()));
        }
    }
    ordered.sort();
    // Summaries of dropped anchors stay in history (append-only) but must
    // not leak into raw ranges.
    let live: std::collections::HashSet<&str> =
        anchors.iter().map(|anchor| anchor.id.as_str()).collect();
    let raw_range = |from: u64, to: u64, out: &mut Vec<Message>| {
        for (message, seq) in history.iter().zip(seqs.iter()) {
            if *seq < from || *seq > to {
                continue;
            }
            let orphan = message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get(ANCHOR_ID_METADATA_KEY))
                .and_then(|value| value.as_str())
                .is_some_and(|id| !live.contains(id));
            if !orphan {
                out.push(message.clone());
            }
        }
    };
    let mut active = Vec::new();
    let mut cursor = first;
    for (start, end, anchor_id) in ordered {
        if end < cursor {
            continue;
        }
        let seg_start = start.max(cursor);
        if seg_start > cursor {
            raw_range(cursor, seg_start.saturating_sub(1), &mut active);
        }
        match summary_id_of(&anchor_id) {
            Some(summary) => active.push(summary),
            None => raw_range(seg_start, end, &mut active),
        }
        cursor = end.saturating_add(1).max(cursor);
    }
    if cursor <= latest {
        raw_range(cursor, latest, &mut active);
    }
    active
}

#[cfg(test)]
mod anchor_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use wf_types::message::{MessageContentValue, MessageRole};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1_000_000);

    fn msg(role: MessageRole, text: &str) -> Message {
        Message {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed).to_string(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn text_of(message: &Message) -> String {
        match &message.content {
            MessageContentValue::Text(text) => text.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn anchor_range_projects_summary_plus_tail() {
        let vars = Arc::new(DashMap::new());
        append_context(
            &vars,
            "array",
            vec![
                msg(MessageRole::User, "one"),
                msg(MessageRole::User, "two"),
                msg(MessageRole::User, "three"),
            ],
        );
        let id = anchor_context_range(
            &vars,
            "array",
            0,
            1,
            "head settled".to_string(),
            "tester".to_string(),
        )
        .expect("anchor accepted");
        assert_eq!(context_anchors(&vars, "array").len(), 1);
        assert_eq!(context_anchors(&vars, "array")[0].id, id);
        let active = get_context(&vars, "array");
        assert_eq!(active.len(), 2);
        assert_eq!(text_of(&active[0]), "head settled");
        assert_eq!(text_of(&active[1]), "three");
        // Full history is lossless: archived prefix plus the active view.
        let full = get_context_history(&vars, "array");
        assert_eq!(full.len(), 4);
        // Overlaps and bad ranges are rejected; history is untouched.
        assert!(
            anchor_context_range(&vars, "array", 1, 2, "x".to_string(), "t".to_string()).is_err()
        );
        assert!(
            anchor_context_range(&vars, "array", 5, 6, "x".to_string(), "t".to_string()).is_err()
        );
        assert!(
            anchor_context_range(&vars, "array", 2, 2, "  ".to_string(), "t".to_string()).is_err()
        );
        // Removing the anchor restores the raw array without the orphan summary.
        assert!(remove_context_anchor(&vars, "array", &id));
        assert!(!remove_context_anchor(&vars, "array", &id));
        let active = get_context(&vars, "array");
        assert_eq!(active.len(), 3);
        assert_eq!(text_of(&active[0]), "one");
    }

    #[test]
    fn engine_replacement_records_auto_segment_in_range_order() {
        let vars = Arc::new(DashMap::new());
        append_context(
            &vars,
            "array",
            vec![
                msg(MessageRole::User, "one"),
                msg(MessageRole::User, "two"),
                msg(MessageRole::User, "three"),
            ],
        );
        anchor_context_range(&vars, "array", 0, 0, "first".to_string(), "t".to_string())
            .expect("anchor accepted");
        anchor_context_range(&vars, "array", 2, 2, "third".to_string(), "t".to_string())
            .expect("anchor accepted");
        let first_id = context_anchors(&vars, "array")[0].id.clone();
        let replacement = wf_execution_shared::Replacement {
            start_seq: 0,
            end_seq: 1,
            summary: msg(MessageRole::Assistant, "auto"),
            archive_ref: "archive://0-1".to_string(),
            proof_hint: wf_execution_shared::ShrinkProof {
                old_tokens: 100,
                new_tokens: 10,
            },
        };
        let pruned =
            apply_engine_replacement(&vars, "array", &replacement).expect("replacement applied");
        assert_eq!(pruned, vec![first_id]);
        // The contained manual is gone; the auto segment joins the table and
        // the later manual composes after it in interval order.
        let anchors = context_anchors(&vars, "array");
        assert_eq!(anchors.len(), 2);
        let auto = anchors
            .iter()
            .find(|anchor| anchor.is_auto())
            .expect("auto segment recorded");
        assert_eq!(auto.seq_range(), Some((0, 1)));
        let active = get_context(&vars, "array");
        assert_eq!(text_of(&active[0]), "auto");
        assert!(active.iter().any(|message| text_of(message) == "third"));
    }

    #[test]
    fn engine_replacement_rejected_when_covered_by_settled_anchor() {
        let vars = Arc::new(DashMap::new());
        append_context(
            &vars,
            "array",
            vec![
                msg(MessageRole::User, "one"),
                msg(MessageRole::User, "two"),
                msg(MessageRole::User, "three"),
            ],
        );
        anchor_context_range(
            &vars,
            "array",
            0,
            2,
            "all settled".to_string(),
            "t".to_string(),
        )
        .expect("anchor accepted");
        let replacement = wf_execution_shared::Replacement {
            start_seq: 1,
            end_seq: 1,
            summary: msg(MessageRole::Assistant, "auto"),
            archive_ref: "archive://1-1".to_string(),
            proof_hint: wf_execution_shared::ShrinkProof {
                old_tokens: 100,
                new_tokens: 10,
            },
        };
        assert!(apply_engine_replacement(&vars, "array", &replacement).is_none());
        assert_eq!(context_anchors(&vars, "array").len(), 1);
    }

    #[test]
    fn engine_replacement_deactivates_overlapping_blocks() {
        let vars = Arc::new(DashMap::new());
        append_context(
            &vars,
            "array",
            vec![
                msg(MessageRole::User, "one"),
                msg(MessageRole::User, "two"),
                msg(MessageRole::User, "three"),
            ],
        );
        sync_array_blocks(
            &vars,
            "array",
            200_000,
            &wf_types::config::limits::CompactionLimits::default(),
        );
        assert!(!compaction_state(&vars, "array").blocks.is_empty());
        let replacement = wf_execution_shared::Replacement {
            start_seq: 0,
            end_seq: 1,
            summary: msg(MessageRole::Assistant, "auto"),
            archive_ref: "archive://0-1".to_string(),
            proof_hint: wf_execution_shared::ShrinkProof {
                old_tokens: 100,
                new_tokens: 10,
            },
        };
        apply_engine_replacement(&vars, "array", &replacement).expect("replacement applied");
        assert!(compaction_state(&vars, "array").blocks.is_empty());
    }

    #[test]
    fn anchored_flight_rejects_manual_anchor() {
        let vars = Arc::new(DashMap::new());
        append_context(&vars, "array", vec![msg(MessageRole::User, "one")]);
        let version = array_version(&vars, "array");
        let mut state = wf_execution_shared::TokenTrackerState::default();
        state.compression_flights.insert(
            "array".to_string(),
            wf_execution_shared::CompressionFlight {
                version,
                started_at_ms: wf_common::now(),
                forced: false,
            },
        );
        vars.insert(
            crate::handler::llm::token_budget::TRACKER_STATE_KEY.to_string(),
            serde_json::to_value(&state).expect("tracker state serializes"),
        );
        assert!(
            anchor_context_range(&vars, "array", 0, 0, "x".to_string(), "t".to_string(),).is_err()
        );
        // A newer append moves the version past the flight anchor, so the
        // manual anchor proceeds without clearing emitter-owned state.
        append_context(&vars, "array", vec![msg(MessageRole::User, "two")]);
        anchor_context_range(&vars, "array", 0, 0, "head".to_string(), "t".to_string())
            .expect("anchor accepted after stale flight");
    }

    #[test]
    fn message_ids_resolve_to_stable_sequence_ranges() {
        let vars = Arc::new(DashMap::new());
        append_context(
            &vars,
            "array",
            vec![
                msg(MessageRole::User, "one"),
                msg(MessageRole::User, "two"),
                msg(MessageRole::User, "three"),
            ],
        );
        let (history, seqs) = history_with_seqs(&vars, "array");
        let ids: Vec<String> = history.iter().map(|m| m.id.clone()).collect();
        assert_eq!(
            message_seq_range(&history, &seqs, Some(&ids[0]), &ids[1]),
            Ok((0, 1))
        );
        assert_eq!(
            message_seq_range(&history, &seqs, None, &ids[2]),
            Ok((0, 2))
        );
        assert!(message_seq_range(&history, &seqs, Some(&ids[2]), &ids[0]).is_err());
        assert!(message_seq_range(&history, &seqs, None, "missing").is_err());
        assert_eq!(message_id_of_seq(&history, &seqs, 1), Some(ids[1].clone()));
        assert_eq!(message_id_of_seq(&history, &seqs, 99), None);
    }
}

/// Resolve message ids to their stable sequence coordinates in one named
/// array. The end message must exist; an absent start resolves to the
/// first message. The error names the offender so the caller can point
/// at it. UI-facing entrance to [`anchor_context_range`].
pub fn message_seq_range(
    history: &[Message],
    seqs: &[u64],
    start_message_id: Option<&str>,
    end_message_id: &str,
) -> Result<(u64, u64), String> {
    let end = history
        .iter()
        .position(|message| message.id == end_message_id)
        .ok_or_else(|| format!("unknown anchor end message '{end_message_id}'"))?;
    let start = match start_message_id {
        None => 0,
        Some(start_id) => history
            .iter()
            .position(|message| message.id == start_id)
            .ok_or_else(|| format!("unknown anchor start message '{start_id}'"))?,
    };
    if start > end || end >= seqs.len() {
        return Err("anchor range is inverted".to_string());
    }
    Ok((seqs[start], seqs[end]))
}

/// Message id at one sequence coordinate of a history/seq pair.
pub fn message_id_of_seq(history: &[Message], seqs: &[u64], seq: u64) -> Option<String> {
    seqs.iter()
        .position(|candidate| *candidate == seq)
        .and_then(|index| history.get(index))
        .map(|message| message.id.clone())
}

/// Summaries of every named message array in the variable map: identity
/// plus the counts an array browser needs before loading bodies.
pub fn array_summaries(
    variables: &DashMap<String, Value>,
) -> Vec<wf_types::message::anchors::ArraySummary> {
    use wf_types::message::anchors::ArraySummary;
    let mut summaries: Vec<ArraySummary> = list_context_ids(variables)
        .into_iter()
        .map(|context_id| {
            let (history, _) = history_with_seqs(variables, &context_id);
            ArraySummary {
                message_count: history.len(),
                anchor_count: context_anchors(variables, &context_id).len(),
                context_id,
            }
        })
        .collect();
    summaries.sort_by(|a, b| a.context_id.cmp(&b.context_id));
    summaries
}
