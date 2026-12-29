//! Draft lifecycle shared by every editable definition kind.
//!
//! A draft is an unpublished definition under edit. Every kind answers the
//! same questions about a draft — does one exist, which lifecycle state is
//! it in, can it be promoted, what does promoting it produce — and this
//! module owns those answers. What stays with the definition it belongs to
//! is the payload, the parse-level check and the formal save: those differ
//! per kind and sit next to the definition they describe.
//!
//! The service is parameterized by the kind of definition rather than by
//! the definition itself, so a caller that knows "this is an agent draft"
//! reaches the same lifecycle rules as one that knows "this is a workflow
//! draft" without either side re-implementing them.

use serde::Serialize;
use wf_storage::adapter::agent::AgentStorageAdapter;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::node_template::NodeTemplateStorageAdapter;
use wf_storage::adapter::trigger_template::TriggerTemplateStorageAdapter;
use wf_storage::adapter::workflow::WorkflowStorageAdapter;
use wf_types::ValidationError;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// The kinds of definition that can be edited and therefore can carry a
/// draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefinitionKind {
    Workflow,
    Agent,
    Node,
    Trigger,
}

impl DefinitionKind {
    /// Stable wire name of the definition kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workflow => "workflow",
            Self::Agent => "agent",
            Self::Node => "node",
            Self::Trigger => "trigger",
        }
    }
}

/// Lifecycle view of a definition id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStatus {
    Draft,
    Formal,
    Expired,
}

impl LifecycleStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            LifecycleStatus::Draft => "draft",
            LifecycleStatus::Formal => "formal",
            LifecycleStatus::Expired => "expired",
        }
    }
}

/// What a promotion produced.
#[derive(Debug, Clone)]
pub struct PromotionOutcome {
    /// Issues the formal save raised without rejecting it.
    pub warnings: Vec<ValidationError>,
    /// The definitions that reference the promoted one, with the level each
    /// reached after revalidation.
    pub impact: crate::infra::dependency::UpdateImpactReport,
}

/// Lifecycle view of a definition id.
///
/// A draft is an editable document; the formal definition is the one that
/// runs. A workflow that exists but is stale is marked expired, because the
/// stored graph no longer matches what its dependants reference.
pub async fn lifecycle_of(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> Option<LifecycleStatus> {
    if draft_exists(ctx, kind, id).await {
        return Some(LifecycleStatus::Draft);
    }
    if is_stale(ctx, kind, id) {
        return Some(LifecycleStatus::Expired);
    }
    Some(LifecycleStatus::Formal)
}

/// Whether a draft of this kind exists for the id.
pub async fn draft_exists(ctx: &ApiContext, kind: DefinitionKind, id: &str) -> bool {
    match kind {
        DefinitionKind::Workflow => ctx.storage.workflow_draft.exists(id).await.unwrap_or(false),
        DefinitionKind::Agent => ctx.storage.agent_draft.exists(id).await.unwrap_or(false),
        DefinitionKind::Node => ctx.storage.node_draft.exists(id).await.unwrap_or(false),
        DefinitionKind::Trigger => ctx.storage.trigger_draft.exists(id).await.unwrap_or(false),
    }
}

/// Delete a draft. Reports whether one was there.
pub async fn delete_draft(ctx: &ApiContext, kind: DefinitionKind, id: &str) -> ApiResult<bool> {
    match kind {
        DefinitionKind::Workflow => Ok(ctx.storage.workflow_draft.delete(id).await?),
        DefinitionKind::Agent => Ok(ctx.storage.agent_draft.delete(id).await?),
        DefinitionKind::Node => Ok(ctx.storage.node_draft.delete(id).await?),
        DefinitionKind::Trigger => Ok(ctx.storage.trigger_draft.delete(id).await?),
    }
}

/// One formal definition loaded for snapshot preservation.
enum FormalSnapshot {
    Workflow(Box<wf_types::WorkflowDefinition>),
    Agent(Box<wf_types::agent::AgentDefinition>),
    Node(wf_types::NodeTemplateStorageMetadata),
    Trigger(wf_types::TriggerTemplateStorageMetadata),
}

impl FormalSnapshot {
    fn business_version(&self) -> Option<String> {
        match self {
            Self::Workflow(definition) => definition.version.clone(),
            Self::Agent(definition) => definition.version.clone(),
            Self::Node(definition) => definition.version.clone(),
            Self::Trigger(definition) => definition.version.clone(),
        }
    }
}

async fn load_formal_snapshot(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<Option<FormalSnapshot>> {
    match kind {
        DefinitionKind::Workflow => Ok(ctx
            .storage
            .workflow
            .load(id)
            .await?
            .map(|definition| FormalSnapshot::Workflow(Box::new(definition)))),
        DefinitionKind::Agent => Ok(ctx
            .storage
            .agent
            .load(id)
            .await?
            .map(|definition| FormalSnapshot::Agent(Box::new(definition)))),
        DefinitionKind::Node => Ok(ctx
            .storage
            .node_template
            .load(id)
            .await?
            .map(FormalSnapshot::Node)),
        DefinitionKind::Trigger => Ok(ctx
            .storage
            .trigger_template
            .load(id)
            .await?
            .map(FormalSnapshot::Trigger)),
    }
}

async fn snapshot_exists(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    label: &str,
) -> ApiResult<bool> {
    match kind {
        DefinitionKind::Workflow => Ok(ctx
            .storage
            .workflow
            .load_version(id, label)
            .await?
            .is_some()),
        DefinitionKind::Agent => Ok(ctx.storage.agent.load_version(id, label).await?.is_some()),
        DefinitionKind::Node => Ok(ctx
            .storage
            .node_template
            .load_version(id, label)
            .await?
            .is_some()),
        DefinitionKind::Trigger => Ok(ctx
            .storage
            .trigger_template
            .load_version(id, label)
            .await?
            .is_some()),
    }
}

async fn save_formal_snapshot(
    ctx: &ApiContext,
    id: &str,
    label: &str,
    reason: &str,
    snapshot: &FormalSnapshot,
) -> ApiResult<()> {
    let kind = wf_types::SnapshotKind::Automatic;
    match snapshot {
        FormalSnapshot::Workflow(definition) => {
            ctx.storage
                .workflow
                .save_version(id, label, kind, reason, definition)
                .await?
        }
        FormalSnapshot::Agent(definition) => {
            ctx.storage
                .agent
                .save_version(id, label, kind, reason, definition)
                .await?
        }
        FormalSnapshot::Node(definition) => {
            ctx.storage
                .node_template
                .save_version(id, label, kind, reason, definition)
                .await?
        }
        FormalSnapshot::Trigger(definition) => {
            ctx.storage
                .trigger_template
                .save_version(id, label, kind, reason, definition)
                .await?
        }
    }
    Ok(())
}

/// Preserve the current formal definition as an immutable snapshot so an
/// impending replacement can be undone.
///
/// The preferred label is the formal definition's own business version
/// when it carries one, otherwise a timestamped system label built from
/// `fallback`. A label that is already taken is made unique with a
/// timestamp and counter suffix instead of overwriting the existing
/// snapshot. A kind with no formal definition yet has nothing to
/// preserve and succeeds as a no-op; storage failures are propagated.
pub(crate) async fn preserve_formal_snapshot(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    fallback: &str,
) -> ApiResult<()> {
    let Some(formal) = load_formal_snapshot(ctx, kind, id).await? else {
        return Ok(());
    };
    let base = formal
        .business_version()
        .unwrap_or_else(|| format!("{fallback}-{}", wf_common::now()));
    let stamp = wf_common::now();
    let mut candidate = base.clone();
    let mut counter = 0u32;
    loop {
        if snapshot_exists(ctx, kind, id, &candidate).await? {
            counter += 1;
            candidate = format!("{base}-{stamp}-{counter}");
            continue;
        }
        match save_formal_snapshot(ctx, id, &candidate, fallback, &formal).await {
            Ok(()) => return Ok(()),
            // A concurrent preservation claimed the candidate label
            // between the existence check and the insert; move to the
            // next unique label instead of failing the whole mutation.
            Err(ApiError::Storage(wf_storage::error::StorageError::AlreadyExists { .. })) => {
                counter += 1;
                candidate = format!("{base}-{stamp}-{counter}");
            }
            Err(error) => return Err(error),
        }
    }
}

/// Complete validation preview for promotion.
///
/// The returned issues are the ones that do not block the promotion; a draft
/// that cannot be promoted is rejected with the reason instead.
pub async fn validate_draft_complete(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<Vec<ValidationError>> {
    match kind {
        DefinitionKind::Workflow => {
            let draft = crate::workflow::draft::get_draft(ctx, id).await?;
            crate::workflow::validation::validate_workflow_for_publish(ctx, &draft)
                .await
                .map_err(|e| promotion_error(kind, id, e))
        }
        DefinitionKind::Agent => {
            let draft = crate::agent::agent_draft::get_draft(ctx, id).await?;
            crate::agent::validate_agent_definition(ctx, &draft)
                .map_err(|e| promotion_error(kind, id, e))
        }
        DefinitionKind::Node => {
            let draft = crate::template::node_draft::get_draft(ctx, id).await?;
            let result = crate::template::node_template::validate_node_template_dry_run(&draft);
            complete_dry_run(kind, id, result).map_err(|e| promotion_error(kind, id, e))
        }
        DefinitionKind::Trigger => {
            let draft = crate::trigger::trigger_draft::get_draft(ctx, id).await?;
            let result = crate::trigger::template::validate_dry_run(ctx, &draft).await?;
            complete_dry_run(kind, id, result).map_err(|e| promotion_error(kind, id, e))
        }
    }
}

/// Turn a dry-run validation result into promotion preview output.
///
/// An invalid draft cannot be promoted and is rejected with the reason;
/// a valid one promotes with its warnings.
fn complete_dry_run(
    kind: DefinitionKind,
    id: &str,
    result: wf_types::ValidationResult,
) -> ApiResult<Vec<ValidationError>> {
    if result.is_valid() {
        return Ok(result.warnings);
    }
    let detail = result
        .errors
        .iter()
        .map(|e| format!("{}: {}", e.field, e.message))
        .collect::<Vec<_>>()
        .join("; ");
    Err(ApiError::Validation(format!(
        "draft {} '{id}' cannot be promoted: {detail}",
        kind.as_str()
    )))
}

/// Promote a draft to its formal definition.
///
/// The formal version in place is snapshotted first, so a promotion can be
/// undone by rolling back to it. The draft is removed once the formal
/// definition is in place.
pub async fn promote_draft(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<PromotionOutcome> {
    match kind {
        DefinitionKind::Workflow => {
            let mut draft = crate::workflow::draft::get_draft(ctx, id).await?;
            // A canvas draft is a revision of the workflow it was derived
            // from, so promoting it produces that workflow's formal
            // definition rather than a second one.
            let owner = crate::workflow::draft::draft_owner_id(ctx, id).await?;
            draft.id = owner.clone();
            crate::workflow::validation::validate_workflow_for_publish(ctx, &draft).await?;
            preserve_formal_snapshot(ctx, DefinitionKind::Workflow, &owner, "pre-promote").await?;
            let impact =
                crate::workflow::definition::save_workflow_with_impact(ctx, &draft).await?;
            let _ = delete_draft(ctx, kind, id).await;
            Ok(PromotionOutcome {
                warnings: Vec::new(),
                impact,
            })
        }
        DefinitionKind::Agent => {
            let draft = crate::agent::agent_draft::get_draft(ctx, id).await?;
            crate::agent::validate_agent_definition(ctx, &draft)?;
            preserve_formal_snapshot(ctx, DefinitionKind::Agent, id, "pre-promote").await?;
            let warnings = crate::agent::save_agent_template(ctx, &draft).await?;
            let impact = crate::infra::dependency::check_update_impact(
                ctx,
                crate::infra::dependency::DependencyKind::SubWorkflow,
                id,
            )
            .await?;
            let _ = delete_draft(ctx, kind, id).await;
            Ok(PromotionOutcome { warnings, impact })
        }
        DefinitionKind::Node => {
            let draft = crate::template::node_draft::get_draft(ctx, id).await?;
            crate::template::node_template::validate_template_full(&draft)?;
            preserve_formal_snapshot(ctx, DefinitionKind::Node, id, "pre-promote").await?;
            crate::template::node_template::save_node_template(ctx, &draft).await?;
            let impact = crate::infra::dependency::check_update_impact(
                ctx,
                crate::infra::dependency::DependencyKind::Node,
                id,
            )
            .await?;
            let _ = delete_draft(ctx, kind, id).await;
            Ok(PromotionOutcome {
                warnings: Vec::new(),
                impact,
            })
        }
        DefinitionKind::Trigger => {
            let draft = crate::trigger::trigger_draft::get_draft(ctx, id).await?;
            crate::trigger::template::validate_formal_save(ctx, &draft).await?;
            preserve_formal_snapshot(ctx, DefinitionKind::Trigger, id, "pre-promote").await?;
            crate::trigger::template::save(ctx, &draft).await?;
            let impact = crate::infra::dependency::check_update_impact(
                ctx,
                crate::infra::dependency::DependencyKind::Trigger,
                id,
            )
            .await?;
            let _ = delete_draft(ctx, kind, id).await;
            Ok(PromotionOutcome {
                warnings: Vec::new(),
                impact,
            })
        }
    }
}

/// Mark the summary whose label equals the formal definition's current
/// business version as the current one. Storage always reports `false`
/// because it does not know which row is formal.
pub(crate) fn mark_current(
    summaries: &mut [wf_types::VersionSummary],
    formal_version: Option<&str>,
) {
    for summary in summaries {
        summary.is_current = formal_version == Some(summary.label.as_str());
    }
}

/// Delete every version snapshot stored under one formal definition.
///
/// Snapshot rows share the entity table under the `{id}:v` prefix, so
/// removal is a prefix sweep over the kind's own store. Errors are
/// propagated: a formal definition whose snapshots survive deletion
/// would resurrect as a ghost with unreachable history.
pub(crate) async fn delete_all_formal_snapshots(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<()> {
    use wf_storage::domain::store::QueryFilter;
    use wf_storage::domain::Store;

    let prefix = format!("{id}:v");
    let filter = QueryFilter::new().with_id_prefix(&prefix);
    match kind {
        DefinitionKind::Workflow => {
            let store = ctx.storage.workflow.store();
            for (composite_id, _) in store.list(Some(&filter)).await? {
                store.delete(&composite_id).await?;
            }
        }
        DefinitionKind::Agent => {
            let store = ctx.storage.agent.store();
            for (composite_id, _) in store.list(Some(&filter)).await? {
                store.delete(&composite_id).await?;
            }
        }
        DefinitionKind::Node => {
            let store = ctx.storage.node_template.store();
            for (composite_id, _) in store.list(Some(&filter)).await? {
                store.delete(&composite_id).await?;
            }
        }
        DefinitionKind::Trigger => {
            let store = ctx.storage.trigger_template.store();
            for (composite_id, _) in store.list(Some(&filter)).await? {
                store.delete(&composite_id).await?;
            }
        }
    }
    Ok(())
}

/// Whether a saved version is still pinned by a formal reference.
///
/// A workflow version is in use when a stored execution record was
/// pinned to it, or when any formal workflow references it through a
/// versioned sub-workflow or triggered-workflow config key. A node
/// template version is in use when any formal workflow node config
/// references the template under that version. Agent and trigger
/// snapshots have no definition-level pinning site, so they are never
/// in use through this scan.
pub(crate) async fn version_pin_in_use(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    label: &str,
) -> ApiResult<bool> {
    use wf_storage::adapter::execution::WorkflowExecutionListOptions;

    if kind == DefinitionKind::Workflow {
        let records = crate::workflow::execution::list_executions(
            ctx,
            Some(WorkflowExecutionListOptions {
                workflow_id_filter: Some(id.to_string()),
                ..Default::default()
            }),
        )
        .await?;
        if records
            .iter()
            .any(|record| record.workflow_version.as_deref() == Some(label))
        {
            return Ok(true);
        }
    }
    let pairs: &[(&str, &str)] = match kind {
        DefinitionKind::Workflow => &[
            ("subgraph_id", "subgraph_version"),
            ("embed_id", "subgraph_version"),
            ("triggered_workflow_id", "triggered_workflow_version"),
        ],
        DefinitionKind::Node => &[
            ("template_id", "template_version"),
            ("node_template_id", "template_version"),
        ],
        DefinitionKind::Agent | DefinitionKind::Trigger => &[],
    };
    if pairs.is_empty() {
        return Ok(false);
    }
    let workflows = ctx.storage.workflow.list(None).await?;
    Ok(workflows.iter().any(|workflow| {
        workflow.nodes.iter().any(|node| {
            node.config
                .as_ref()
                .is_some_and(|config| config_pins_version(config, pairs, id, label))
        })
    }))
}

/// Recursively check a JSON value for an object carrying both the
/// reference id key and its version key with the pinned values.
fn config_pins_version(
    value: &serde_json::Value,
    pairs: &[(&str, &str)],
    id: &str,
    label: &str,
) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            let pinned = pairs.iter().any(|(id_key, version_key)| {
                map.get(*id_key).and_then(|v| v.as_str()) == Some(id)
                    && map.get(*version_key).and_then(|v| v.as_str()) == Some(label)
            });
            pinned
                || map
                    .values()
                    .any(|nested| config_pins_version(nested, pairs, id, label))
        }
        serde_json::Value::Array(items) => items
            .iter()
            .any(|nested| config_pins_version(nested, pairs, id, label)),
        _ => false,
    }
}

/// Resolve the release label for a versioned update of one definition.
///
/// An explicit label must be a strict business version with no saved
/// snapshot yet; reusing a taken label is a conflict. A generated label
/// increments the current business version by the strategy and keeps
/// stepping by patch while the candidate is already taken by a snapshot.
pub(crate) async fn resolve_release_label(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    current_version: Option<&str>,
    explicit_version: Option<&str>,
    strategy: wf_types::VersionStrategy,
) -> ApiResult<String> {
    if let Some(version) = explicit_version {
        wf_types::version::parse_business_version(version).map_err(ApiError::Validation)?;
        if snapshot_exists(ctx, kind, id, version).await? {
            return Err(ApiError::Conflict(format!(
                "{} version '{version}' already has a saved snapshot",
                kind.as_str()
            )));
        }
        return Ok(version.to_string());
    }
    let mut candidate =
        wf_types::version::auto_increment_version(current_version.unwrap_or("0.0.0"), strategy)
            .map_err(ApiError::Validation)?;
    while snapshot_exists(ctx, kind, id, &candidate).await? {
        candidate =
            wf_types::version::auto_increment_version(&candidate, wf_types::VersionStrategy::Patch)
                .map_err(ApiError::Validation)?;
    }
    Ok(candidate)
}

/// The rejection a promotion fails with: the reason, named by the kind of
/// definition that produced it.
fn promotion_error(kind: DefinitionKind, id: &str, error: ApiError) -> ApiError {
    match error {
        ApiError::Validation(detail) => ApiError::Validation(format!(
            "draft {} '{id}' cannot be promoted: {detail}",
            kind.as_str()
        )),
        other => other,
    }
}

/// Whether the formal definition of this id is stale.
fn is_stale(ctx: &ApiContext, kind: DefinitionKind, id: &str) -> bool {
    match kind {
        DefinitionKind::Workflow => ctx.is_stale(id),
        // Only workflows carry a graph whose shape can drift from its
        // dependants; every other kind never goes stale on its own.
        DefinitionKind::Agent | DefinitionKind::Node | DefinitionKind::Trigger => false,
    }
}
