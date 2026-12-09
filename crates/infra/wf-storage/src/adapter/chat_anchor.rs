//! Linear chat anchor storage: one user-defined folding anchor per row,
//! keyed by the anchor id and indexed by session.

use std::future::Future;

use crate::adapter::base::BaseStorageAdapter;
use crate::domain::entity::Entity;
use crate::domain::store::{FilterOp, QueryFilter};
use crate::error::StorageError;
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct ChatAnchorListOptions {
    pub session_id_filter: Option<String>,
}

impl From<ChatAnchorListOptions> for QueryFilter {
    fn from(opts: ChatAnchorListOptions) -> Self {
        let mut filter = QueryFilter::new();
        if let Some(value) = opts.session_id_filter {
            filter.add_op(FilterOp::Eq("sessionId".into(), value));
        }
        filter
    }
}

impl Entity for wf_types::ChatAnchorRecord {
    type Metadata = Value;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn entity_type() -> &'static str {
        "chat_anchor"
    }

    fn metadata(&self) -> Self::Metadata {
        serde_json::json!({
            "sessionId": self.session_id,
            "createdAt": self.anchor.created_at,
        })
    }
}

pub trait ChatAnchorStorageAdapter:
    BaseStorageAdapter<wf_types::ChatAnchorRecord, ChatAnchorListOptions>
{
    /// Anchors of one linear session, oldest first.
    fn list_by_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> impl Future<Output = Result<Vec<wf_types::ChatAnchorRecord>, StorageError>> + Send + 'a;
}
