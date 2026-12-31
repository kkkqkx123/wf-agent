use super::macros::*;
use serde_json::Value;
use std::collections::HashMap;

use crate::adapter::agent::AgentStorageAdapter;
use crate::adapter::agent_draft::AgentDraftStorageAdapter;
use crate::adapter::agent_execution::AgentExecutionStorageAdapter;
use crate::adapter::agent_loop::AgentLoopStorageAdapter;
use crate::adapter::agent_profile::AgentProfileStorageAdapter;
use crate::adapter::base::BaseStorageAdapter;
use crate::adapter::chat_anchor::{ChatAnchorListOptions, ChatAnchorStorageAdapter};
use crate::adapter::checkpoint::CheckpointStorageAdapter;
use crate::adapter::conversation_tree::{
    ConversationTreeListOptions, ConversationTreeStorageAdapter,
};
use crate::adapter::execution::WorkflowExecutionStorageAdapter;
use crate::adapter::message::{MessageListOptions, MessageStorageAdapter};
use crate::adapter::metrics::{MetricRecord, MetricsDataPoint, MetricsStorageAdapter};
use crate::adapter::node_draft::NodeDraftStorageAdapter;
use crate::adapter::node_template::NodeTemplateStorageAdapter;
use crate::adapter::schedule_cursor::ScheduleCursorStorageAdapter;
use crate::adapter::script::ScriptStorageAdapter;
use crate::adapter::task::TaskStorageAdapter;
use crate::adapter::template_usage::TemplateUsageStorageAdapter;
use crate::adapter::tool::ToolStorageAdapter;
use crate::adapter::tool_definition::ToolDefinitionStorageAdapter;
use crate::adapter::trigger_draft::TriggerDraftStorageAdapter;
use crate::adapter::trigger_execution::TriggerExecutionStorageAdapter;
use crate::adapter::trigger_template::TriggerTemplateStorageAdapter;
use crate::adapter::user_interaction::UserInteractionStorageAdapter;
use crate::adapter::variable::{VariableListOptions, VariableStorageAdapter};
use crate::adapter::workflow::WorkflowStorageAdapter;
use crate::adapter::workflow_draft::WorkflowDraftStorageAdapter;
use crate::domain::store::{QueryFilter, Store, StoreExt};
use crate::error::StorageError;
use crate::store::entity_store::EntityStore;

/// Build one version summary from a stored snapshot row. The label comes
/// from the row metadata written at save time; the composite id is the
/// fallback identity when metadata lacks it.
fn version_summary(prefix: &str, id: &str, metadata: &Value) -> wf_types::VersionSummary {
    let label = metadata
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| id.strip_prefix(prefix).unwrap_or(id).to_string());
    let snapshot_kind = snapshot_kind_of(metadata, &label);
    wf_types::VersionSummary {
        label,
        snapshot_created_at: metadata
            .get("snapshotCreatedAt")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        content_hash: metadata
            .get("contentHash")
            .and_then(Value::as_str)
            .map(str::to_string),
        name: metadata
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        author: metadata
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        snapshot_kind,
        reason: metadata
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        is_current: false,
    }
}

/// Snapshot classification recorded at save time. Rows written before
/// classification existed carry no value; those infer from the label:
/// a strict business version reads as a release, anything else as an
/// automatic preservation.
fn snapshot_kind_of(metadata: &Value, label: &str) -> wf_types::SnapshotKind {
    if let Some(kind) = metadata
        .get("snapshotKind")
        .and_then(Value::as_str)
        .and_then(wf_types::SnapshotKind::parse)
    {
        return kind;
    }
    if wf_types::parse_business_version(label).is_ok() {
        wf_types::SnapshotKind::Release
    } else {
        wf_types::SnapshotKind::Automatic
    }
}

/// Build the metadata row written beside one snapshot payload.
#[allow(clippy::too_many_arguments)]
fn snapshot_metadata(
    entity_type: &str,
    id_key: &str,
    id: &str,
    version: &str,
    kind: wf_types::SnapshotKind,
    reason: &str,
    name: &str,
    author: &str,
    data: &[u8],
) -> Value {
    serde_json::json!({
        "entityType": entity_type,
        id_key: id,
        "version": version,
        "snapshotKind": kind.as_str(),
        "reason": reason,
        "compressed": false,
        "name": name,
        "author": author,
        "snapshotCreatedAt": chrono::Utc::now().timestamp_millis(),
        "contentHash": crate::util::hash::compute_hash(data),
    })
}

/// List the version summaries stored under one definition id, newest
/// first with the label as a deterministic tiebreak.
async fn list_version_summaries<S: Store>(
    store: &S,
    id: &str,
) -> Result<Vec<wf_types::VersionSummary>, StorageError> {
    let prefix = format!("{}:v", id);
    let filter = QueryFilter::new().with_id_prefix(&prefix);
    let rows = store.list(Some(&filter)).await?;
    let mut summaries: Vec<wf_types::VersionSummary> = rows
        .iter()
        .map(|(row_id, metadata)| version_summary(&prefix, row_id, metadata))
        .collect();
    sort_version_summaries(&mut summaries);
    Ok(summaries)
}

/// Load one snapshot's raw payload, verifying the recorded content hash
/// when the row carries one. Rows without a hash are accepted as-is:
/// they predate hash recording and development data is rebuilt rather
/// than migrated.
async fn load_snapshot_data<S: Store>(
    store: &S,
    composite_id: &str,
) -> Result<Option<Vec<u8>>, StorageError> {
    let Some((data, metadata)) = store.load(composite_id).await? else {
        return Ok(None);
    };
    if let Some(expected) = metadata.get("contentHash").and_then(Value::as_str) {
        let actual = crate::util::hash::compute_hash(&data);
        if actual != expected {
            return Err(StorageError::Integrity {
                id: composite_id.to_string(),
                expected: expected.to_string(),
                actual,
            });
        }
    }
    Ok(Some(data))
}

/// Order summaries newest first, with the label as a deterministic
/// tiebreak for snapshots written in the same millisecond.
fn sort_version_summaries(summaries: &mut [wf_types::VersionSummary]) {
    summaries.sort_by(|a, b| {
        b.snapshot_created_at
            .cmp(&a.snapshot_created_at)
            .then_with(|| b.label.cmp(&a.label))
    });
}

/// Snapshots are immutable: refuse to store over an existing composite
/// identity instead of silently replacing the saved content.
async fn ensure_snapshot_absent<S: Store>(
    store: &S,
    composite_id: &str,
) -> Result<(), StorageError> {
    if store.exists(composite_id).await? {
        return Err(StorageError::AlreadyExists {
            id: composite_id.to_string(),
        });
    }
    Ok(())
}

// ─── WorkflowStorageAdapter ───

impl<S: Store + StoreExt> WorkflowStorageAdapter for WorkflowStorage<S> {
    async fn update_metadata(
        &self,
        id: &str,
        metadata: &HashMap<String, Value>,
    ) -> Result<(), StorageError> {
        if let Some(data) = self.store().load(id).await? {
            let mut full_meta = data.1;
            if let Some(obj) = full_meta.as_object_mut() {
                for (k, v) in metadata {
                    obj.insert(k.clone(), v.clone());
                }
            }
            self.store().save(id, &data.0, &full_meta).await?;
        }
        Ok(())
    }

    async fn save_version(
        &self,
        workflow_id: &str,
        version: &str,
        kind: wf_types::SnapshotKind,
        reason: &str,
        template: &wf_types::WorkflowDefinition,
    ) -> Result<(), StorageError> {
        let composite_id = format!("{}:v{}", workflow_id, version);
        ensure_snapshot_absent(self.store(), &composite_id).await?;
        let data = serde_json::to_vec(template)?;
        let author = template
            .metadata
            .as_ref()
            .and_then(|m| m.author.clone())
            .unwrap_or_default();
        let metadata = snapshot_metadata(
            <wf_types::WorkflowDefinition as crate::domain::Entity>::entity_type(),
            "workflowId",
            workflow_id,
            version,
            kind,
            reason,
            &template.name,
            &author,
            &data,
        );
        self.store().save(&composite_id, &data, &metadata).await
    }

    async fn list_versions(
        &self,
        workflow_id: &str,
    ) -> Result<Vec<wf_types::VersionSummary>, StorageError> {
        list_version_summaries(self.store(), workflow_id).await
    }

    async fn load_version(
        &self,
        workflow_id: &str,
        version: &str,
    ) -> Result<Option<wf_types::WorkflowDefinition>, StorageError> {
        let composite_id = format!("{}:v{}", workflow_id, version);
        match load_snapshot_data(self.store(), &composite_id).await? {
            Some(data) => Ok(Some(serde_json::from_slice(&data)?)),
            None => Ok(None),
        }
    }

    async fn delete_version(&self, workflow_id: &str, version: &str) -> Result<bool, StorageError> {
        let composite_id = format!("{}:v{}", workflow_id, version);
        let existed = self.entity_store.exists(&composite_id).await?;
        self.entity_store.delete(&composite_id).await?;
        Ok(existed)
    }
}

// ─── AgentStorageAdapter (version support) ───

impl<S: Store + StoreExt> AgentStorageAdapter for AgentStorage<S> {
    async fn save_version(
        &self,
        agent_id: &str,
        version: &str,
        kind: wf_types::SnapshotKind,
        reason: &str,
        definition: &wf_types::agent::AgentDefinition,
    ) -> Result<(), StorageError> {
        let composite_id = format!("{}:v{}", agent_id, version);
        ensure_snapshot_absent(self.store(), &composite_id).await?;
        let data = serde_json::to_vec(definition)?;
        let author = definition
            .metadata
            .as_ref()
            .and_then(|m| m.author.clone())
            .unwrap_or_default();
        let metadata = snapshot_metadata(
            "agent_definition",
            "agentId",
            agent_id,
            version,
            kind,
            reason,
            &definition.name,
            &author,
            &data,
        );
        self.store().save(&composite_id, &data, &metadata).await
    }

    async fn list_versions(
        &self,
        agent_id: &str,
    ) -> Result<Vec<wf_types::VersionSummary>, StorageError> {
        list_version_summaries(self.store(), agent_id).await
    }

    async fn load_version(
        &self,
        agent_id: &str,
        version: &str,
    ) -> Result<Option<wf_types::agent::AgentDefinition>, StorageError> {
        let composite_id = format!("{}:v{}", agent_id, version);
        match load_snapshot_data(self.store(), &composite_id).await? {
            Some(data) => Ok(Some(serde_json::from_slice(&data)?)),
            None => Ok(None),
        }
    }

    async fn delete_version(&self, agent_id: &str, version: &str) -> Result<bool, StorageError> {
        let composite_id = format!("{}:v{}", agent_id, version);
        let existed = self.entity_store.exists(&composite_id).await?;
        self.entity_store.delete(&composite_id).await?;
        Ok(existed)
    }
}

// ─── WorkflowExecutionStorageAdapter ───

impl<S: Store + StoreExt> WorkflowExecutionStorageAdapter for WorkflowExecutionStorage<S> {
    async fn update_status(
        &self,
        id: &str,
        status: &wf_types::ExecutionStatus,
    ) -> Result<(), StorageError> {
        if let Some(mut entity) = self.entity_store.load(id).await? {
            entity.status = status.clone();
            self.entity_store.save(&entity).await?;
        }
        Ok(())
    }
}

// ─── CheckpointStorageAdapter ───

impl<S: Store + StoreExt> CheckpointStorageAdapter for CheckpointStorage<S> {
    async fn list_by_entities_with_metadata(
        &self,
        entity_ids: &[String],
        entity_type: &str,
    ) -> Result<Vec<wf_types::Checkpoint>, StorageError> {
        let mut results = Vec::new();
        for eid in entity_ids {
            let entries = self.list_by_entity(eid, entity_type).await?;
            results.extend(entries);
        }
        Ok(results)
    }

    async fn list_by_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
    ) -> Result<Vec<wf_types::Checkpoint>, StorageError> {
        let filter = QueryFilter::new()
            .with_field("entityId", entity_id)
            .with_entity_type(entity_type);
        self.entity_store.list(Some(&filter)).await
    }

    async fn get_latest_by_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
    ) -> Result<Option<wf_types::Checkpoint>, StorageError> {
        let filter = QueryFilter::new()
            .with_field("entityId", entity_id)
            .with_entity_type(entity_type)
            .with_order_by("timestamp", true)
            .with_limit(1);
        Ok(self
            .entity_store
            .list(Some(&filter))
            .await?
            .into_iter()
            .next())
    }

    async fn list_latest_by_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
        limit: u64,
    ) -> Result<Vec<wf_types::Checkpoint>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let filter = QueryFilter::new()
            .with_field("entityId", entity_id)
            .with_entity_type(entity_type)
            .with_order_by("timestamp", true)
            .with_limit(limit);
        let mut results = self.entity_store.list(Some(&filter)).await?;
        results.sort_by(|a, b| (a.timestamp, &a.id).cmp(&(b.timestamp, &b.id)));
        Ok(results)
    }

    async fn count_by_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
    ) -> Result<u64, StorageError> {
        let filter = QueryFilter::new()
            .with_field("entityId", entity_id)
            .with_entity_type(entity_type);
        self.entity_store.count(Some(&filter)).await
    }

    async fn delete_by_entity(
        &self,
        entity_id: &str,
        entity_type: &str,
    ) -> Result<u64, StorageError> {
        let filter = QueryFilter::new()
            .with_field("entityId", entity_id)
            .with_entity_type(entity_type);
        let entries = self.entity_store.list_metadata(Some(&filter)).await?;
        let count = entries.len() as u64;
        for (id, _) in &entries {
            self.entity_store.delete(id).await?;
        }
        Ok(count)
    }

    async fn get_entity_metadata(
        &self,
        entity_id: &str,
    ) -> Result<Option<HashMap<String, Value>>, StorageError> {
        match self.store().load(entity_id).await? {
            Some((_, meta)) => {
                let map = meta
                    .as_object()
                    .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                Ok(map)
            }
            None => Ok(None),
        }
    }

    async fn set_entity_metadata(
        &self,
        entity_id: &str,
        metadata: &HashMap<String, Value>,
    ) -> Result<(), StorageError> {
        if let Some((data, mut meta)) = self.store().load(entity_id).await? {
            if let Some(obj) = meta.as_object_mut() {
                for (k, v) in metadata {
                    obj.insert(k.clone(), v.clone());
                }
            }
            self.store().save(entity_id, &data, &meta).await?;
        }
        Ok(())
    }
}

// ─── TaskStorageAdapter ───

impl<S: Store + StoreExt> TaskStorageAdapter for TaskStorage<S> {
    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        self.count_by_field("status").await
    }

    async fn cleanup(&self, older_than: i64) -> Result<u64, StorageError> {
        let filter = QueryFilter::new().with_field_lt("createdAt", older_than);
        let entries = self.entity_store.list_metadata(Some(&filter)).await?;
        let mut deleted = 0u64;
        for (id, _) in &entries {
            self.entity_store.delete(id).await?;
            deleted += 1;
        }
        Ok(deleted)
    }
}

// ─── AgentExecutionStorageAdapter ───

impl<S: Store + StoreExt> AgentExecutionStorageAdapter for AgentExecutionStorage<S> {
    async fn list_by_definition(
        &self,
        definition_id: &str,
    ) -> Result<Vec<wf_types::AgentExecution>, StorageError> {
        let filter = QueryFilter::new().with_field("definitionId", definition_id);
        self.entity_store.list(Some(&filter)).await
    }

    async fn update_status(
        &self,
        id: &str,
        status: &wf_types::ExecutionStatus,
    ) -> Result<(), StorageError> {
        if let Some(mut entity) = self.entity_store.load(id).await? {
            entity.status = status.clone();
            self.entity_store.save(&entity).await?;
        }
        Ok(())
    }
}

// ─── AgentLoopStorageAdapter ───

impl<S: Store + StoreExt> AgentLoopStorageAdapter for AgentLoopStorage<S> {
    async fn update_status(&self, id: &str, status: &str) -> Result<(), StorageError> {
        if let Some(mut entity) = self.entity_store.load(id).await? {
            entity.status = status.to_string();
            self.entity_store.save(&entity).await?;
        }
        Ok(())
    }

    async fn list_by_status(
        &self,
        status: &str,
    ) -> Result<Vec<wf_types::AgentLoopStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("status", status);
        self.entity_store.list(Some(&filter)).await
    }

    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        self.count_by_field("status").await
    }
}

// ─── ToolStorageAdapter ───

impl<S: Store + StoreExt> ToolStorageAdapter for ToolStorage<S> {
    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        self.count_by_field("toolType").await
    }

    async fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<Option<wf_types::ToolStorageMetadata>, StorageError> {
        // Low-contention management toggle: at most one operator flips a tool
        // at a time, so the unlocked read-modify-write helper applies.
        self.entity_store
            .mutate(id, |tool| {
                tool.enabled = enabled;
                tool.updated_at = chrono::Utc::now().timestamp_millis();
                Ok(())
            })
            .await
    }
}

// ─── ToolDefinitionStorageAdapter ───

impl<S: Store + StoreExt> ToolDefinitionStorageAdapter for ToolDefinitionStorage<S> {
    async fn list_by_tool_type(
        &self,
        tool_type: &str,
    ) -> Result<Vec<wf_types::tool::Tool>, StorageError> {
        let filter = QueryFilter::new().with_field("toolType", tool_type);
        self.entity_store.list(Some(&filter)).await
    }
}

// ─── ScriptStorageAdapter ───

impl<S: Store + StoreExt> ScriptStorageAdapter for ScriptStorage<S> {
    async fn list_by_language(
        &self,
        language: &str,
    ) -> Result<Vec<wf_types::ScriptStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("language", language);
        self.entity_store.list(Some(&filter)).await
    }

    async fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<Option<wf_types::ScriptStorageMetadata>, StorageError> {
        // Low-contention management toggle: same single-writer assumption as
        // the tool switch above.
        self.entity_store
            .mutate(id, |script| {
                script.enabled = enabled;
                script.updated_at = chrono::Utc::now().timestamp_millis();
                Ok(())
            })
            .await
    }
}

// ─── NodeTemplateStorageAdapter ───

impl<S: Store + StoreExt> NodeTemplateStorageAdapter for NodeTemplateStorage<S> {
    async fn list_by_node_type(
        &self,
        node_type: &str,
    ) -> Result<Vec<wf_types::NodeTemplateStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("nodeType", node_type);
        self.entity_store.list(Some(&filter)).await
    }

    async fn save_version(
        &self,
        node_id: &str,
        version: &str,
        kind: wf_types::SnapshotKind,
        reason: &str,
        template: &wf_types::NodeTemplateStorageMetadata,
    ) -> Result<(), StorageError> {
        let composite_id = format!("{}:v{}", node_id, version);
        ensure_snapshot_absent(self.store(), &composite_id).await?;
        let data = serde_json::to_vec(template)?;
        let metadata = snapshot_metadata(
            <wf_types::NodeTemplateStorageMetadata as crate::domain::Entity>::entity_type(),
            "nodeId",
            node_id,
            version,
            kind,
            reason,
            &template.name,
            "",
            &data,
        );
        self.store().save(&composite_id, &data, &metadata).await
    }

    async fn list_versions(
        &self,
        node_id: &str,
    ) -> Result<Vec<wf_types::VersionSummary>, StorageError> {
        list_version_summaries(self.store(), node_id).await
    }

    async fn load_version(
        &self,
        node_id: &str,
        version: &str,
    ) -> Result<Option<wf_types::NodeTemplateStorageMetadata>, StorageError> {
        let composite_id = format!("{}:v{}", node_id, version);
        match load_snapshot_data(self.store(), &composite_id).await? {
            Some(data) => Ok(Some(serde_json::from_slice(&data)?)),
            None => Ok(None),
        }
    }

    async fn delete_version(&self, node_id: &str, version: &str) -> Result<bool, StorageError> {
        let composite_id = format!("{}:v{}", node_id, version);
        let existed = self.entity_store.exists(&composite_id).await?;
        self.entity_store.delete(&composite_id).await?;
        Ok(existed)
    }
}

// ─── AgentProfileStorageAdapter ───

impl<S: Store + StoreExt> AgentProfileStorageAdapter for AgentProfileStorage<S> {
    async fn get_first(
        &self,
    ) -> Result<Option<wf_types::AgentProfileStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_limit(1);
        Ok(self
            .entity_store
            .list(Some(&filter))
            .await?
            .into_iter()
            .next())
    }
}

// ─── UserInteractionStorageAdapter ───

impl<S: Store + StoreExt> UserInteractionStorageAdapter for UserInteractionStorage<S> {
    async fn list_by_execution(
        &self,
        execution_id: &str,
    ) -> Result<Vec<wf_types::UserInteractionStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("executionId", execution_id);
        self.entity_store.list(Some(&filter)).await
    }

    async fn list_by_status(
        &self,
        status: &str,
    ) -> Result<Vec<wf_types::UserInteractionStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("status", status);
        self.entity_store.list(Some(&filter)).await
    }

    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        self.count_by_field("status").await
    }
}

// ─── TriggerExecutionStorageAdapter ───

impl<S: Store + StoreExt> TriggerExecutionStorageAdapter for TriggerExecutionStorage<S> {
    async fn list_by_trigger(
        &self,
        trigger_name: &str,
    ) -> Result<Vec<wf_types::TriggerExecutionStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("triggerName", trigger_name);
        self.entity_store.list(Some(&filter)).await
    }

    async fn list_by_execution(
        &self,
        execution_id: &str,
    ) -> Result<Vec<wf_types::TriggerExecutionStorageMetadata>, StorageError> {
        // An execution's trigger history covers both directions: rows it
        // emitted (execution_id) and rows that created it (child link,
        // whose execution_id is the absent/emitting side). The metadata
        // filter language has no cross-field OR, so filter in memory.
        let mut rows = self.entity_store.list(None).await?;
        rows.retain(|row| {
            row.execution_id.as_deref() == Some(execution_id)
                || row.child_execution_id.as_deref() == Some(execution_id)
        });
        Ok(rows)
    }

    async fn list_by_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Vec<wf_types::TriggerExecutionStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("workflowId", workflow_id);
        self.entity_store.list(Some(&filter)).await
    }

    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        let entries = self.entity_store.list_metadata(None).await?;
        let mut stats = HashMap::new();
        for (_, meta) in &entries {
            let outcome = meta
                .get("outcome")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            *stats.entry(outcome.to_string()).or_insert(0) += 1;
        }
        Ok(stats)
    }

    async fn cleanup(&self, older_than: i64) -> Result<u64, StorageError> {
        let filter = QueryFilter::new().with_field_lt("triggeredAt", older_than);
        let entries = self.entity_store.list_metadata(Some(&filter)).await?;
        let mut deleted = 0u64;
        for (id, _) in &entries {
            self.entity_store.delete(id).await?;
            deleted += 1;
        }
        Ok(deleted)
    }
}

// ─── ScheduleCursorStorageAdapter ───

impl<S: Store + StoreExt> ScheduleCursorStorageAdapter for ScheduleCursorStorage<S> {}

// ─── ConversationTreeStorageAdapter ───

impl<S: Store + StoreExt> ConversationTreeStorageAdapter for ConversationTreeStorage<S> {
    async fn list_by_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<wf_types::ConversationTree>, StorageError> {
        let options = ConversationTreeListOptions {
            session_id_filter: Some(session_id.to_string()),
            ..Default::default()
        };
        let filter: QueryFilter = options.into();
        self.entity_store.list(Some(&filter)).await
    }

    async fn load_session_tree(
        &self,
        session_id: &str,
    ) -> Result<Option<wf_types::ConversationTree>, StorageError> {
        // One session owns at most one `Session` tree; the rest of its rows are
        // pooled grafts, which are read by id only.
        let trees = self.list_by_session(session_id).await?;
        Ok(trees
            .into_iter()
            .find(|tree| tree.kind == wf_types::TreeKind::Session))
    }
}

// ─── MessageStorageAdapter ───

impl<S: Store + StoreExt> MessageStorageAdapter for MessageStorage<S> {
    async fn list_by_execution(
        &self,
        execution_id: &str,
        options: Option<MessageListOptions>,
    ) -> Result<Vec<wf_types::MessageStorageMetadata>, StorageError> {
        let options = options.unwrap_or_default();
        let mut options = options;
        options.execution_id_filter = Some(execution_id.to_string());
        let filter: QueryFilter = options.into();
        self.entity_store.list(Some(&filter)).await
    }

    async fn list_by_agent_loop(
        &self,
        agent_loop_id: &str,
        options: Option<MessageListOptions>,
    ) -> Result<Vec<wf_types::MessageStorageMetadata>, StorageError> {
        let mut options = options.unwrap_or_default();
        options.agent_loop_id_filter = Some(agent_loop_id.to_string());
        let filter: QueryFilter = options.into();
        self.entity_store.list(Some(&filter)).await
    }

    async fn get_stats(&self) -> Result<HashMap<String, u64>, StorageError> {
        self.count_by_field("role").await
    }

    async fn latest_session_anchor(&self) -> Result<Option<String>, StorageError> {
        // Metadata-only scan (no payload blobs): keep only messages scoped to
        // a session anchor, then reduce to the anchor with the newest
        // timestamp. Doing the reduction here keeps the "find the resumable
        // session" policy out of every CLI frontend.
        let entries = self.entity_store.list_metadata(None).await?;
        let all = entries.into_iter().filter_map(|(_, meta)| {
            let anchor = meta
                .get("agentLoopId")
                .and_then(|v| v.as_str())
                .map(str::to_string)?;
            let timestamp = meta.get("timestamp").and_then(|v| v.as_i64())?;
            Some((timestamp, anchor))
        });
        let mut latest: Option<(i64, String)> = None;
        for (timestamp, anchor) in all {
            if latest.as_ref().is_none_or(|(ts, _)| timestamp > *ts) {
                latest = Some((timestamp, anchor));
            }
        }
        Ok(latest.map(|(_, anchor)| anchor))
    }
}

// ─── VariableStorageAdapter ───

impl<S: Store + StoreExt> VariableStorageAdapter for VariableStorage<S> {
    async fn get_by_scope(
        &self,
        execution_id: Option<&str>,
        scope: &str,
        name: &str,
    ) -> Result<Option<wf_types::VariableStorageMetadata>, StorageError> {
        let id = wf_types::VariableStorageMetadata::composite_id(execution_id, scope, name);
        self.entity_store.load(&id).await
    }

    async fn list_by_execution(
        &self,
        execution_id: &str,
        options: Option<VariableListOptions>,
    ) -> Result<Vec<wf_types::VariableStorageMetadata>, StorageError> {
        let mut options = options.unwrap_or_default();
        options.execution_id_filter = Some(execution_id.to_string());
        let filter: QueryFilter = options.into();
        self.entity_store.list(Some(&filter)).await
    }

    async fn list_by_scope(
        &self,
        scope: &str,
        options: Option<VariableListOptions>,
    ) -> Result<Vec<wf_types::VariableStorageMetadata>, StorageError> {
        let mut options = options.unwrap_or_default();
        options.scope_filter = Some(scope.to_string());
        let filter: QueryFilter = options.into();
        self.entity_store.list(Some(&filter)).await
    }

    async fn delete_by_execution(&self, execution_id: &str) -> Result<u64, StorageError> {
        let filter = QueryFilter::new().with_field("executionId", execution_id);
        let entries = self.entity_store.list_metadata(Some(&filter)).await?;
        let mut deleted = 0u64;
        for (id, _) in &entries {
            self.entity_store.delete(id).await?;
            deleted += 1;
        }
        Ok(deleted)
    }
}

// ─── TemplateUsageStorageAdapter ───

fn template_usage_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl<S: Store + StoreExt> TemplateUsageStorageAdapter for TemplateUsageStorage<S> {
    async fn increment(&self, template_id: &str, kind: &str) -> Result<u64, StorageError> {
        let now = template_usage_now();
        let mut record =
            self.entity_store
                .load(template_id)
                .await?
                .unwrap_or(wf_types::TemplateUsageMetadata {
                    id: template_id.to_string(),
                    template_id: template_id.to_string(),
                    kind: kind.to_string(),
                    count: 0,
                    created_at: now,
                    updated_at: now,
                });
        record.count += 1;
        record.updated_at = now;
        self.entity_store.save(&record).await?;
        Ok(record.count)
    }

    async fn get_count(&self, template_id: &str) -> Result<u64, StorageError> {
        Ok(self
            .entity_store
            .load(template_id)
            .await?
            .map(|record| record.count)
            .unwrap_or(0))
    }
}

// ─── TriggerTemplateStorageAdapter ───

impl<S: Store + StoreExt> TriggerTemplateStorageAdapter for TriggerTemplateStorage<S> {
    async fn list_by_classification(
        &self,
        classification: &str,
    ) -> Result<Vec<wf_types::TriggerTemplateStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("classification", classification);
        self.entity_store.list(Some(&filter)).await
    }

    async fn list_by_category(
        &self,
        category: &str,
    ) -> Result<Vec<wf_types::TriggerTemplateStorageMetadata>, StorageError> {
        let filter = QueryFilter::new().with_field("category", category);
        self.entity_store.list(Some(&filter)).await
    }

    async fn save_version(
        &self,
        trigger_id: &str,
        version: &str,
        kind: wf_types::SnapshotKind,
        reason: &str,
        template: &wf_types::TriggerTemplateStorageMetadata,
    ) -> Result<(), StorageError> {
        let composite_id = format!("{}:v{}", trigger_id, version);
        ensure_snapshot_absent(self.store(), &composite_id).await?;
        let data = serde_json::to_vec(template)?;
        let metadata = snapshot_metadata(
            <wf_types::TriggerTemplateStorageMetadata as crate::domain::Entity>::entity_type(),
            "triggerId",
            trigger_id,
            version,
            kind,
            reason,
            &template.name,
            "",
            &data,
        );
        self.store().save(&composite_id, &data, &metadata).await
    }

    async fn list_versions(
        &self,
        trigger_id: &str,
    ) -> Result<Vec<wf_types::VersionSummary>, StorageError> {
        list_version_summaries(self.store(), trigger_id).await
    }

    async fn load_version(
        &self,
        trigger_id: &str,
        version: &str,
    ) -> Result<Option<wf_types::TriggerTemplateStorageMetadata>, StorageError> {
        let composite_id = format!("{}:v{}", trigger_id, version);
        match load_snapshot_data(self.store(), &composite_id).await? {
            Some(data) => Ok(Some(serde_json::from_slice(&data)?)),
            None => Ok(None),
        }
    }

    async fn delete_version(&self, trigger_id: &str, version: &str) -> Result<bool, StorageError> {
        let composite_id = format!("{}:v{}", trigger_id, version);
        let existed = self.entity_store.exists(&composite_id).await?;
        self.entity_store.delete(&composite_id).await?;
        Ok(existed)
    }
}

// ─── MetricsStorageAdapter (standalone, no BaseStorageAdapter) ───

#[derive(Clone)]
pub struct MetricsStorage<S> {
    entity_store: EntityStore<S, MetricRecord>,
}

impl<S: Store> MetricsStorage<S> {
    pub fn new(store: S) -> Self {
        Self {
            entity_store: EntityStore::new(store),
        }
    }

    pub fn inner(&self) -> &S {
        self.entity_store.inner()
    }

    pub fn store(&self) -> &S {
        self.entity_store.inner()
    }
}

impl<S: Store + StoreExt> MetricsStorageAdapter for MetricsStorage<S> {
    async fn save_batch(&self, points: &[MetricsDataPoint]) -> Result<(), StorageError> {
        let records: Vec<MetricRecord> = points
            .iter()
            .cloned()
            .map(MetricRecord::from_point)
            .collect();
        self.entity_store.save_batch(&records).await
    }

    async fn query(
        &self,
        name: &str,
        start_time: i64,
        end_time: i64,
    ) -> Result<Vec<MetricsDataPoint>, StorageError> {
        let filter = QueryFilter::new()
            .with_field("metricName", name)
            .with_timestamp_range(start_time, end_time)
            .with_order_by("timestamp", false);
        let records = self.entity_store.list(Some(&filter)).await?;
        Ok(records.into_iter().map(|r| r.point).collect())
    }

    async fn delete_old(&self, older_than: i64) -> Result<u64, StorageError> {
        let filter = QueryFilter::new().with_field_lt("timestamp", older_than);
        let entries = self.entity_store.list_metadata(Some(&filter)).await?;
        let mut deleted = 0u64;
        for (id, _) in &entries {
            self.entity_store.delete(id).await?;
            deleted += 1;
        }
        Ok(deleted)
    }
}

// ─── Draft / Template storage adapters ───

impl<S: Store + StoreExt> WorkflowDraftStorageAdapter for WorkflowDraftStorage<S> {}

impl<S: Store + StoreExt> AgentDraftStorageAdapter for AgentDraftStorage<S> {}

impl<S: Store + StoreExt> NodeDraftStorageAdapter for NodeDraftStorage<S> {}

impl<S: Store + StoreExt> TriggerDraftStorageAdapter for TriggerDraftStorage<S> {}

impl<S: Store + StoreExt> ChatAnchorStorageAdapter for ChatAnchorStorage<S> {
    async fn list_by_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<wf_types::ChatAnchorRecord>, StorageError> {
        let filter: QueryFilter = ChatAnchorListOptions {
            session_id_filter: Some(session_id.to_string()),
        }
        .into();
        let mut anchors = self.entity_store.list(Some(&filter)).await?;
        anchors.sort_by_key(|record| record.anchor.created_at);
        Ok(anchors)
    }
}
