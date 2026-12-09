//! Linear chat anchor record: one user-defined folding anchor bound to
//! a session. Tree anchors live in the tree document and agent anchors in
//! the session state; only linear chat needs a table because its history
//! has no owning document.

use serde::{Deserialize, Serialize};

use super::super::{message::anchors::Anchor, Id};

/// Persisted linear-chat anchor, keyed by the anchor id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatAnchorRecord {
    pub id: super::super::Id,
    /// Owning chat `session_id`.
    pub session_id: Id,
    /// The anchor itself (position, caller-written summary, author).
    pub anchor: Anchor,
}
