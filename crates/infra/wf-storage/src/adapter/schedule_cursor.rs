use crate::adapter::base::BaseStorageAdapter;
use crate::domain::store::{FilterOp, QueryFilter};

/// List options for schedule cursor rows. Cursors are read by key (the
/// schedule name), so the only supported paging is offset/limit.
#[derive(Debug, Clone, Default)]
pub struct ScheduleCursorListOptions {
    pub offset: Option<u64>,
    pub limit: Option<u64>,
}

impl From<ScheduleCursorListOptions> for QueryFilter {
    fn from(opts: ScheduleCursorListOptions) -> Self {
        let mut filter = QueryFilter::new();
        if let Some(offset) = opts.offset {
            filter.add_op(FilterOp::Offset(offset));
        }
        if let Some(limit) = opts.limit {
            filter.add_op(FilterOp::Limit(limit));
        }
        filter
    }
}

/// Storage port for schedule fire cursors. Reads and writes go through
/// the base adapter keyed by schedule name; no cursor-specific queries
/// exist.
pub trait ScheduleCursorStorageAdapter:
    BaseStorageAdapter<wf_types::ScheduleCursorStorageMetadata, ScheduleCursorListOptions>
{
}
