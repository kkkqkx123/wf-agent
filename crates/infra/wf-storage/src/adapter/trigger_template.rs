use std::future::Future;

use crate::adapter::base::BaseStorageAdapter;
use crate::domain::store::{FilterOp, QueryFilter};
use crate::error::StorageError;

#[derive(Debug, Clone, Default)]
pub struct TriggerTemplateListOptions {
    pub offset: Option<u64>,
    pub limit: Option<u64>,
    pub classification_filter: Option<String>,
    pub name_filter: Option<String>,
    pub category_filter: Option<String>,
    pub enabled_filter: Option<bool>,
}

impl From<TriggerTemplateListOptions> for QueryFilter {
    fn from(opts: TriggerTemplateListOptions) -> Self {
        let mut filter = QueryFilter::new();
        if let Some(offset) = opts.offset {
            filter.add_op(FilterOp::Offset(offset));
        }
        if let Some(limit) = opts.limit {
            filter.add_op(FilterOp::Limit(limit));
        }
        if let Some(value) = opts.classification_filter {
            filter.add_op(FilterOp::Eq("classification".into(), value));
        }
        if let Some(value) = opts.name_filter {
            filter.add_op(FilterOp::Eq("name".into(), value));
        }
        if let Some(value) = opts.category_filter {
            filter.add_op(FilterOp::Eq("category".into(), value));
        }
        if let Some(value) = opts.enabled_filter {
            filter.add_op(FilterOp::Eq("enabled".into(), value.to_string()));
        }
        filter
    }
}

pub trait TriggerTemplateStorageAdapter:
    BaseStorageAdapter<wf_types::TriggerTemplateStorageMetadata, TriggerTemplateListOptions>
{
    fn list_by_classification<'a>(
        &'a self,
        classification: &'a str,
    ) -> impl Future<Output = Result<Vec<wf_types::TriggerTemplateStorageMetadata>, StorageError>>
           + Send
           + 'a;

    fn list_by_category<'a>(
        &'a self,
        category: &'a str,
    ) -> impl Future<Output = Result<Vec<wf_types::TriggerTemplateStorageMetadata>, StorageError>>
           + Send
           + 'a;

    fn save_version<'a>(
        &'a self,
        trigger_id: &'a str,
        version: &'a str,
        kind: wf_types::SnapshotKind,
        reason: &'a str,
        template: &'a wf_types::TriggerTemplateStorageMetadata,
    ) -> impl Future<Output = Result<(), StorageError>> + Send + 'a;

    fn list_versions<'a>(
        &'a self,
        trigger_id: &'a str,
    ) -> impl Future<Output = Result<Vec<wf_types::VersionSummary>, StorageError>> + Send + 'a;

    fn load_version<'a>(
        &'a self,
        trigger_id: &'a str,
        version: &'a str,
    ) -> impl Future<Output = Result<Option<wf_types::TriggerTemplateStorageMetadata>, StorageError>>
           + Send
           + 'a;

    fn delete_version<'a>(
        &'a self,
        trigger_id: &'a str,
        version: &'a str,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send + 'a;
}
