//! Session tree browser: a read-only navigable tree of one session.
//!
//! Legacy sessions expose a linear trunk: conversation messages oldest-first
//! with checkpoint section markers interleaved by timestamp. Tree sessions
//! additionally carry parent edges and an active leaf, so the same browser can
//! show a real branch tree. In-tree jumps move the head via the tree leaf
//! endpoint; checkpoint headers own foldable sections on the linear view.
//! The nearest checkpoint at-or-before each node is recorded for
//! checkpoint-based branching in legacy sessions.
//!
//! All assembly, filtering, searching, folding and selection-keep rules are
//! pure functions over plain data so they unit-test without a client.

use std::collections::{BTreeMap, BTreeSet};

use wf_types::message::{Message, MessageContent, MessageContentValue, MessageRole};

/// Upper bound on assembled nodes; the newest messages win and the status
/// line reports the truncation. Keeps opens of huge sessions interactive.
pub const SESSION_TREE_NODE_CAP: usize = 1500;

/// Display width budget for one assembled row. Rows are single-line
/// summaries pre-truncated here; the draw layer additionally clips to the
/// popup width, so no horizontal panning is needed.
pub const SESSION_TREE_ROW_CHARS: usize = 160;

/// One row of the session tree.
#[derive(Debug, Clone)]
pub struct TreeNode {
    /// Message id, or `checkpoint:<id>` for section headers.
    pub id: String,
    pub kind: TreeNodeKind,
    /// Single-line display text, pre-truncated to [`SESSION_TREE_ROW_CHARS`].
    pub text: String,
    /// Full text behind the row, used for per-row copy.
    pub full_text: String,
    /// Unix milliseconds; orders headers among messages.
    pub timestamp: i64,
    /// Nearest checkpoint at-or-before this node; the phase 2 branch source.
    pub checkpoint_id: Option<String>,
    /// Tool name for tool rows, used by search.
    pub tool_name: Option<String>,
    /// Tool success for tool rows, when known.
    pub success: Option<bool>,
}

/// Row kinds. `System` rows are bookkeeping and hidden outside `All`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeNodeKind {
    User,
    Assistant,
    Tool,
    Checkpoint,
    Summary,
    System,
}

impl TreeNodeKind {
    /// Leading glyph, reusing the transcript vocabulary.
    pub fn glyph(self) -> &'static str {
        match self {
            TreeNodeKind::User => "❯",
            TreeNodeKind::Assistant => "◆",
            TreeNodeKind::Tool => "▲",
            TreeNodeKind::Checkpoint => "⬢",
            TreeNodeKind::Summary => "▦",
            TreeNodeKind::System => "·",
        }
    }
}

/// View filter for the tree browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TreeFilter {
    /// Hide bookkeeping rows (system messages).
    #[default]
    Default,
    /// Default minus tool rows.
    NoTools,
    /// Show everything.
    All,
    /// Only client-side bookmarked rows.
    Bookmarked,
}

impl TreeFilter {
    pub fn label(self) -> &'static str {
        match self {
            TreeFilter::Default => "default",
            TreeFilter::NoTools => "no-tools",
            TreeFilter::All => "all",
            TreeFilter::Bookmarked => "marked",
        }
    }

    /// Cycle forward: default -> no-tools -> all -> marked -> default.
    pub fn cycle(self) -> TreeFilter {
        match self {
            TreeFilter::Default => TreeFilter::NoTools,
            TreeFilter::NoTools => TreeFilter::All,
            TreeFilter::All => TreeFilter::Bookmarked,
            TreeFilter::Bookmarked => TreeFilter::Default,
        }
    }

    pub(crate) fn keeps(self, kind: TreeNodeKind) -> bool {
        match self {
            TreeFilter::Default => kind != TreeNodeKind::System,
            TreeFilter::NoTools => kind != TreeNodeKind::System && kind != TreeNodeKind::Tool,
            // Bookmarked narrows by bookmark set in the visible pass, not
            // by kind, so it keeps every kind here.
            TreeFilter::All | TreeFilter::Bookmarked => true,
        }
    }
}

/// One checkpoint point extracted from a chain response.
#[derive(Debug, Clone)]
pub struct CheckpointPoint {
    pub id: String,
    pub timestamp: i64,
}

/// Flatten a checkpoint chain response into points. Both the agent-loop
/// capped item view (`items` of checkpoints) and the execution chain
/// analysis shape (chains of nested `checkpoints` arrays) fold into one
/// timestamped pool; callers decide by timestamp, never by position.
pub fn checkpoint_points(value: &serde_json::Value) -> Vec<CheckpointPoint> {
    let items = value
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .or_else(|| value.as_array().cloned())
        .unwrap_or_default();
    let mut flat: Vec<serde_json::Value> = Vec::new();
    for item in items {
        if let Some(nested) = item.get("checkpoints").and_then(|v| v.as_array()) {
            flat.extend(nested.iter().cloned());
        } else {
            flat.push(item);
        }
    }
    flat.iter()
        .filter_map(|cp| {
            Some(CheckpointPoint {
                id: cp.get("id")?.as_str()?.to_string(),
                timestamp: cp.get("timestamp")?.as_i64()?,
            })
        })
        .collect()
}

/// Plain-text content of a message, skipping tool/image payloads.
/// Image blocks collapse to a placeholder so image-carrying turns stay
/// visible where no image renderer exists.
fn message_text(message: &Message) -> String {
    match &message.content {
        MessageContentValue::Text(text) => text.clone(),
        MessageContentValue::Rich(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessageContent::Text { text } => Some(text.clone()),
                MessageContent::Thinking { thinking, .. } => Some(thinking.clone()),
                MessageContent::ToolResult { tool_result } => Some(tool_result.content.clone()),
                MessageContent::ImageUrl { image_url } => {
                    Some(wf_types::message::image_block_label(image_url))
                }
                MessageContent::ToolUse { .. }
                | MessageContent::InputAudio { .. }
                | MessageContent::OutputAudio { .. }
                | MessageContent::FileInput { .. }
                | MessageContent::RedactedThinking { .. }
                | MessageContent::Native { .. } => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Declared tool calls on the message envelope plus bare `ToolUse` parts.
/// Returns `(name, arguments preview, success)` per call.
fn tool_calls_of(message: &Message) -> Vec<(String, String, Option<bool>)> {
    let mut calls: Vec<(String, String, Option<bool>)> = Vec::new();
    if let Some(declared) = &message.tool_calls {
        for call in declared {
            calls.push((
                call.function.name.clone(),
                call.function.arguments.clone(),
                None,
            ));
        }
    }
    if let MessageContentValue::Rich(parts) = &message.content {
        for part in parts {
            match part {
                MessageContent::ToolUse { tool_use } => {
                    if calls.iter().any(|(name, _, _)| name == &tool_use.name) {
                        continue;
                    }
                    let preview = tool_use.input.to_string();
                    calls.push((tool_use.name.clone(), preview, None));
                }
                MessageContent::ToolResult { tool_result } => {
                    let success = tool_result.is_error.map(|error| !error);
                    if let Some((_, _, slot)) = calls.iter_mut().find(|(_, _, slot)| slot.is_none())
                    {
                        let _ = slot.insert(success.unwrap_or(true));
                    }
                }
                _ => {}
            }
        }
    }
    // Envelope metadata success marker, as a last resort.
    if let Some(metadata) = message.metadata.as_ref() {
        if let Some(success) = metadata.get("success").and_then(|v| v.as_bool()) {
            for (_, _, slot) in calls.iter_mut() {
                if slot.is_none() {
                    *slot = Some(success);
                }
            }
        }
    }
    calls
}

/// Success signal for a tool-role message.
fn tool_message_success(message: &Message, text: &str) -> bool {
    if let MessageContentValue::Rich(parts) = &message.content {
        for part in parts {
            if let MessageContent::ToolResult { tool_result } = part {
                if let Some(is_error) = tool_result.is_error {
                    return !is_error;
                }
            }
        }
    }
    if let Some(metadata) = message.metadata.as_ref() {
        if let Some(success) = metadata.get("success").and_then(|v| v.as_bool()) {
            return success;
        }
    }
    let lower = text.to_lowercase();
    !(lower.contains("error") || lower.contains("failed"))
}

/// First line of `text`, whitespace-folded and truncated to the row budget.
fn first_line(text: &str) -> String {
    let folded: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = folded.chars().take(SESSION_TREE_ROW_CHARS).collect();
    if folded.chars().count() > SESSION_TREE_ROW_CHARS {
        out.push('…');
    }
    out
}

/// Short id for checkpoint headers.
fn short_id(id: &str) -> String {
    const KEEP: usize = 8;
    if id.len() <= KEEP {
        id.to_string()
    } else {
        id.chars().take(KEEP).collect()
    }
}

/// Assemble the display tree: messages oldest-first with checkpoint section
/// headers interleaved by timestamp, each node carrying its nearest
/// at-or-before checkpoint. Iteration details back the trunk only when no
/// messages were persisted. The newest `SESSION_TREE_NODE_CAP` messages win;
/// `truncated` reports how many oldest messages were dropped.
pub fn assemble_tree(
    messages: &[Message],
    checkpoints: &[CheckpointPoint],
    iterations: &[serde_json::Value],
) -> (Vec<TreeNode>, bool) {
    let mut nodes: Vec<TreeNode> = Vec::new();
    let mut dropped = 0usize;
    if messages.is_empty() {
        for detail in iterations {
            if let Some(content) = detail.get("response_content").and_then(|v| v.as_str()) {
                if !content.trim().is_empty() {
                    nodes.push(TreeNode {
                        id: format!(
                            "iteration:{}",
                            detail
                                .get("iteration")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0)
                        ),
                        kind: TreeNodeKind::Assistant,
                        text: first_line(content),
                        full_text: content.to_string(),
                        timestamp: detail
                            .get("timestamp")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0),
                        checkpoint_id: None,
                        tool_name: None,
                        success: None,
                    });
                }
            }
            if let Some(calls) = detail.get("tool_calls").and_then(|v| v.as_array()) {
                for call in calls {
                    let name = call
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let success = call
                        .get("success")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    nodes.push(TreeNode {
                        id: format!("iteration-tool:{name}"),
                        kind: TreeNodeKind::Tool,
                        text: name.clone(),
                        full_text: name.clone(),
                        timestamp: detail
                            .get("timestamp")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0),
                        checkpoint_id: None,
                        tool_name: Some(name),
                        success: Some(success),
                    });
                }
            }
        }
    } else {
        let kept: &[Message] = if messages.len() > SESSION_TREE_NODE_CAP {
            dropped = messages.len() - SESSION_TREE_NODE_CAP;
            &messages[messages.len() - SESSION_TREE_NODE_CAP..]
        } else {
            messages
        };
        for message in kept {
            let text = message_text(message);
            match message.role {
                MessageRole::User => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    nodes.push(TreeNode {
                        id: message.id.clone(),
                        kind: TreeNodeKind::User,
                        text: first_line(&text),
                        full_text: text,
                        timestamp: message.timestamp,
                        checkpoint_id: None,
                        tool_name: None,
                        success: None,
                    });
                }
                MessageRole::Assistant => {
                    if !text.trim().is_empty() {
                        nodes.push(TreeNode {
                            id: message.id.clone(),
                            kind: TreeNodeKind::Assistant,
                            text: first_line(&text),
                            full_text: text,
                            timestamp: message.timestamp,
                            checkpoint_id: None,
                            tool_name: None,
                            success: None,
                        });
                    }
                    for (name, arguments, success) in tool_calls_of(message) {
                        let preview: String = arguments.chars().take(80).collect();
                        nodes.push(TreeNode {
                            id: format!("{}:{name}", message.id),
                            kind: TreeNodeKind::Tool,
                            text: if preview.trim().is_empty() {
                                name.clone()
                            } else {
                                format!("{name} {preview}")
                            },
                            full_text: format!("{name} {arguments}"),
                            timestamp: message.timestamp,
                            checkpoint_id: None,
                            tool_name: Some(name),
                            success,
                        });
                    }
                }
                MessageRole::Tool => {
                    let name = message
                        .tool_name
                        .clone()
                        .unwrap_or_else(|| "tool".to_string());
                    let success = tool_message_success(message, &text);
                    let body = if text.trim().is_empty() {
                        name.clone()
                    } else {
                        format!("{name}: {}", first_line(&text))
                    };
                    nodes.push(TreeNode {
                        id: message.id.clone(),
                        kind: TreeNodeKind::Tool,
                        text: body,
                        full_text: format!("{name}\n{text}"),
                        timestamp: message.timestamp,
                        checkpoint_id: None,
                        tool_name: Some(name),
                        success: Some(success),
                    });
                }
                MessageRole::System => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    nodes.push(TreeNode {
                        id: message.id.clone(),
                        kind: TreeNodeKind::System,
                        text: first_line(&text),
                        full_text: text,
                        timestamp: message.timestamp,
                        checkpoint_id: None,
                        tool_name: None,
                        success: None,
                    });
                }
            }
        }
    }
    // Checkpoint section headers interleave by timestamp; messages win ties
    // so a checkpoint taken after a turn renders below that turn.
    for point in checkpoints {
        // Skip checkpoints far older than a truncated trunk, but keep the
        // nearest older one as the section anchor for the kept range.
        nodes.push(TreeNode {
            id: format!("checkpoint:{}", point.id),
            kind: TreeNodeKind::Checkpoint,
            text: format!("checkpoint {}", short_id(&point.id)),
            full_text: format!("checkpoint {}", point.id),
            timestamp: point.timestamp,
            checkpoint_id: Some(point.id.clone()),
            tool_name: None,
            success: None,
        });
    }
    nodes.sort_by(|a, b| {
        a.timestamp.cmp(&b.timestamp).then_with(|| {
            let rank = |node: &TreeNode| u8::from(node.kind == TreeNodeKind::Checkpoint);
            rank(a).cmp(&rank(b))
        })
    });
    // Nearest at-or-before checkpoint per node.
    let mut current: Option<String> = None;
    for node in nodes.iter_mut() {
        if node.kind == TreeNodeKind::Checkpoint {
            current = node.checkpoint_id.clone();
        } else if current.is_some() {
            node.checkpoint_id = current.clone();
        }
    }
    (nodes, dropped > 0)
}

/// Assembled tree payload crossing the fetch task boundary.
#[derive(Debug)]
pub struct AssembledTree {
    pub nodes: Vec<TreeNode>,
    pub truncated: bool,
    pub total_messages: usize,
}

/// Scope of a checkpoint restore triggered from the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreScope {
    /// Restore execution/agent-loop state only, into a new tab.
    History,
    /// Restore the linked workspace files only.
    Workspace,
    /// Restore both state and workspace files.
    Both,
}

/// Read-only assembly of a persisted conversation tree.
///
/// One row per node, depth-first in sibling order. The active leaf gets a
/// leading `*` and a stale node a leading `~`; the remaining formatting rules
/// match the linear view so the draw layer needs no second renderer.
pub fn assemble_conversation_tree(
    tree: &wf_types::ConversationTree,
    messages: &BTreeMap<String, Message>,
    active_leaf: Option<&str>,
    dirty: &BTreeSet<String>,
) -> AssembledTree {
    let mut nodes = Vec::new();
    // Pre-order depth-first walk: a node's row lands before its
    // descendants, and siblings keep ordinal order.
    let mut stack: Vec<String> = tree
        .children(&tree.root)
        .iter()
        .rev()
        .map(|child| child.id.clone())
        .collect();
    while let Some(id) = stack.pop() {
        let Some(child) = tree.nodes.get(&id) else {
            continue;
        };
        for grandchild in tree.children(&id).iter().rev() {
            stack.push(grandchild.id.clone());
        }
        {
            let child = child;
            let user = messages.get(&child.user.id);
            let text = user
                .map(|message| message.text_content().to_string())
                .unwrap_or_else(|| child.user.id.clone());
            let mut row = TreeNode {
                id: child.id.clone(),
                kind: TreeNodeKind::User,
                text: String::new(),
                full_text: text.clone(),
                timestamp: child.created_at,
                checkpoint_id: None,
                tool_name: None,
                success: None,
            };
            let mut marks = String::new();
            if dirty.contains(&child.id) {
                marks.push('~');
            }
            if active_leaf == Some(child.id.as_str()) {
                marks.push('*');
            }
            let marker = if marks.is_empty() {
                String::new()
            } else {
                format!("{marks} ")
            };
            row.text = format!("{marker}{}", summarize(&text, SESSION_TREE_ROW_CHARS));
            if nodes.len() < SESSION_TREE_NODE_CAP {
                nodes.push(row);
            }
        }
    }
    let total_messages = tree.nodes.len();
    let truncated = total_messages > nodes.len();
    AssembledTree {
        nodes,
        truncated,
        total_messages,
    }
}

/// Rebuild the minimal tree shape a tree session exposes in its snapshot.
///
/// Bodies are not part of the snapshot, so node refs carry an empty hash; the
/// assembly only needs identity, parent, sibling order, timestamps, deletion
/// and the active leaf. Structural fields are required: a snapshot missing
/// them is rejected instead of guessed, so a corrupt or outdated payload
/// surfaces as an error rather than a misrendered tree.
pub fn conversation_tree_from_snapshot(
    snapshot: &serde_json::Value,
) -> Option<wf_types::ConversationTree> {
    let session_id = snapshot.get("session_id")?.as_str()?.to_string();
    let tree_id = snapshot.get("tree_id")?.as_str()?.to_string();
    let version = snapshot.get("version")?.as_u64()?;
    let profile_id = snapshot
        .get("profile_id")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let active_leaf = snapshot
        .get("active_leaf")
        .and_then(|value| value.as_str())
        .map(str::to_string);

    let mut nodes = BTreeMap::new();
    let mut max_ordinal = 1u64;
    for item in snapshot.get("nodes")?.as_array()? {
        let id = item.get("id")?.as_str()?.to_string();
        let parent = item.get("parent")?.as_str()?.to_string();
        let ordinal = item.get("ordinal")?.as_u64()?;
        max_ordinal = max_ordinal.max(ordinal);
        let created_at = item.get("created_at")?.as_i64()?;
        let updated_at = item.get("updated_at")?.as_i64()?;
        let user_id = item.get("user_message_id")?.as_str()?;
        let user = wf_types::MessageRef::new(user_id, String::new());
        let mut node = match item.get("kind").and_then(|value| value.as_str()) {
            Some("premise") => {
                wf_types::ConversationNode::premise(id, parent, ordinal, user, created_at)
            }
            Some("turn") => wf_types::ConversationNode::turn(id, parent, ordinal, user, created_at),
            _ => return None,
        };
        node.label = item
            .get("label")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        node.base_version = item
            .get("base_version")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        node.deleted_at = item
            .get("deleted")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
            .then_some(created_at);
        node.updated_at = updated_at;
        nodes.insert(node.id.clone(), node);
    }

    Some(wf_types::ConversationTree {
        id: tree_id,
        session_id,
        kind: wf_types::TreeKind::Session,
        root: wf_types::CONVERSATION_ROOT.to_string(),
        nodes,
        active_leaf,
        next_ordinal: max_ordinal.saturating_add(1),
        version,
        origin: None,
        pool: Vec::new(),
        anchors: Vec::new(),
        ops: Vec::new(),
        profile_id,
        generation: snapshot
            .get("generation")
            .and_then(|value| serde_json::from_value(value.clone()).ok()),
        schema_version: wf_types::CONVERSATION_TREE_SCHEMA_VERSION,
        created_at: 0,
        updated_at: 0,
    })
}

/// Index the user/reply bodies a tree path projection carries.
pub fn messages_from_path(entries: &serde_json::Value) -> BTreeMap<String, Message> {
    let mut messages = BTreeMap::new();
    for entry in entries.as_array().into_iter().flatten() {
        let Some(value) = entry.get("message") else {
            continue;
        };
        let Ok(message) = serde_json::from_value::<Message>(value.clone()) else {
            continue;
        };
        messages.insert(message.id.clone(), message);
    }
    messages
}

/// Ids the snapshot marks stale; assembly renders them with a `~` prefix.
pub fn dirty_nodes_from_snapshot(snapshot: &serde_json::Value) -> BTreeSet<String> {
    snapshot
        .get("nodes")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter(|node| node.get("dirty").and_then(|value| value.as_bool()) == Some(true))
        .filter_map(|node| node.get("id").and_then(|value| value.as_str()))
        .map(str::to_string)
        .collect()
}

fn summarize(text: &str, limit: usize) -> String {
    let flat = text.replace('\n', " ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let head: String = flat.chars().take(limit.saturating_sub(1)).collect();
    format!("{head}…")
}

mod view;

pub use view::SessionTree;

#[cfg(test)]
mod test;
