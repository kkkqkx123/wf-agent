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

/// Aggregated validation status of one draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftValidationStatus {
    Valid,
    Invalid,
    Unavailable,
}

/// Structured validation result for a draft without conflating it with an
/// API error. Blocking errors and non-blocking warnings stay separate; an
/// unexpected validation/storage failure degrades to `Unavailable`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DraftValidation {
    pub status: DraftValidationStatus,
    pub errors: Vec<ValidationError>,
    pub warnings: Vec<ValidationError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl DraftValidation {
    pub fn valid(warnings: Vec<ValidationError>) -> Self {
        Self {
            status: DraftValidationStatus::Valid,
            errors: Vec::new(),
            warnings,
            message: None,
        }
    }

    pub fn invalid(errors: Vec<ValidationError>, warnings: Vec<ValidationError>) -> Self {
        Self {
            status: DraftValidationStatus::Invalid,
            errors,
            warnings,
            message: None,
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: DraftValidationStatus::Unavailable,
            errors: Vec::new(),
            warnings: Vec::new(),
            message: Some(message.into()),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.status == DraftValidationStatus::Valid
    }
}

/// List-level summary of one draft with its aggregated validation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DraftSummary {
    pub id: String,
    pub name: String,
    pub updated_at: i64,
    pub validation: DraftValidation,
}

fn validation_outcome(result: ApiResult<Vec<ValidationError>>) -> DraftValidation {
    match result {
        Ok(warnings) => DraftValidation::valid(warnings),
        Err(ApiError::Validation(detail)) => DraftValidation::invalid(
            vec![ValidationError::new("draft", detail)],
            Vec::new(),
        ),
        Err(other) => DraftValidation::unavailable(other.to_string()),
    }
}

fn dry_run_outcome(result: ApiResult<wf_types::ValidationResult>) -> DraftValidation {
    match result {
        Ok(result) if result.is_valid() => DraftValidation::valid(result.warnings),
        Ok(result) => DraftValidation::invalid(result.errors, result.warnings),
        Err(ApiError::Validation(detail)) => DraftValidation::invalid(
            vec![ValidationError::new("draft", detail)],
            Vec::new(),
        ),
        Err(other) => DraftValidation::unavailable(other.to_string()),
    }
}

/// Validate an already loaded workflow draft document.
pub async fn validate_workflow_draft_outcome(
    ctx: &ApiContext,
    draft: &wf_types::WorkflowDefinition,
) -> DraftValidation {
    validation_outcome(
        crate::workflow::validation::validate_workflow_for_publish(ctx, draft).await,
    )
}

/// Validate an already loaded agent draft document.
pub async fn validate_agent_draft_outcome(
    ctx: &ApiContext,
    draft: &wf_types::agent::AgentDefinition,
) -> DraftValidation {
    validation_outcome(crate::agent::validate_agent_definition(ctx, draft))
}

/// Validate an already loaded node template draft document.
pub fn validate_node_draft_outcome(
    draft: &wf_types::NodeTemplateStorageMetadata,
) -> DraftValidation {
    dry_run_outcome(Ok(
        crate::template::node_template::validate_node_template_dry_run(draft),
    ))
}

/// Validate an already loaded trigger template draft document.
pub async fn validate_trigger_draft_outcome(
    ctx: &ApiContext,
    draft: &wf_types::TriggerTemplateStorageMetadata,
) -> DraftValidation {
    dry_run_outcome(crate::trigger::template::validate_dry_run(ctx, draft).await)
}

/// Structured validation result for an existing draft.
pub async fn validate_draft_outcome(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<DraftValidation> {
    match kind {
        DefinitionKind::Workflow => {
            let draft = crate::workflow::draft::get_draft(ctx, id).await?;
            Ok(validate_workflow_draft_outcome(ctx, &draft).await)
        }
        DefinitionKind::Agent => {
            let draft = crate::agent::agent_draft::get_draft(ctx, id).await?;
            Ok(validate_agent_draft_outcome(ctx, &draft).await)
        }
        DefinitionKind::Node => {
            let draft = crate::template::node_draft::get_draft(ctx, id).await?;
            Ok(validate_node_draft_outcome(&draft))
        }
        DefinitionKind::Trigger => {
            let draft = crate::trigger::trigger_draft::get_draft(ctx, id).await?;
            Ok(validate_trigger_draft_outcome(ctx, &draft).await)
        }
    }
}

enum DraftDoc {
    Workflow(wf_types::WorkflowDefinition),
    Agent(wf_types::agent::AgentDefinition),
    Node(wf_types::NodeTemplateStorageMetadata),
    Trigger(wf_types::TriggerTemplateStorageMetadata),
}

impl DraftDoc {
    fn id(&self) -> String {
        match self {
            Self::Workflow(d) => d.id.to_string(),
            Self::Agent(d) => d.id.to_string(),
            Self::Node(d) => d.id.to_string(),
            Self::Trigger(d) => d.id.to_string(),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Workflow(d) => d.name.clone(),
            Self::Agent(d) => d.name.clone(),
            Self::Node(d) => d.name.clone(),
            Self::Trigger(d) => d.name.clone(),
        }
    }

    fn updated_at(&self) -> i64 {
        match self {
            Self::Workflow(d) => d.updated_at,
            Self::Agent(d) => d.updated_at,
            Self::Node(d) => d.updated_at,
            Self::Trigger(d) => d.updated_at,
        }
    }

    async fn validate(&self, ctx: &ApiContext) -> DraftValidation {
        match self {
            Self::Workflow(d) => validate_workflow_draft_outcome(ctx, d).await,
            Self::Agent(d) => validate_agent_draft_outcome(ctx, d).await,
            Self::Node(d) => validate_node_draft_outcome(d),
            Self::Trigger(d) => validate_trigger_draft_outcome(ctx, d).await,
        }
    }
}

async fn load_draft_docs(
    ctx: &ApiContext,
    kind: DefinitionKind,
    definition_id: Option<&str>,
) -> ApiResult<Vec<DraftDoc>> {
    Ok(match kind {
        DefinitionKind::Workflow => {
            let drafts = match definition_id {
                Some(id) => crate::workflow::draft::list_drafts_of(ctx, id).await?,
                None => crate::workflow::draft::list_drafts(ctx).await?,
            };
            drafts.into_iter().map(DraftDoc::Workflow).collect()
        }
        DefinitionKind::Agent => {
            let drafts = match definition_id {
                Some(id) => crate::agent::agent_draft::list_drafts_of(ctx, id).await?,
                None => crate::agent::agent_draft::list_drafts(ctx).await?,
            };
            drafts.into_iter().map(DraftDoc::Agent).collect()
        }
        DefinitionKind::Node => {
            let drafts = match definition_id {
                Some(id) => crate::template::node_draft::list_drafts_of(ctx, id).await?,
                None => crate::template::node_draft::list_drafts(ctx).await?,
            };
            drafts.into_iter().map(DraftDoc::Node).collect()
        }
        DefinitionKind::Trigger => {
            let drafts = match definition_id {
                Some(id) => crate::trigger::trigger_draft::list_drafts_of(ctx, id).await?,
                None => crate::trigger::trigger_draft::list_drafts(ctx).await?,
            };
            drafts.into_iter().map(DraftDoc::Trigger).collect()
        }
    })
}

/// List one page of draft summaries with aggregated validation.
///
/// Validation runs against the documents loaded by the list itself (no
/// second storage read), with a bounded concurrency and per-item failure
/// isolation: a failing item becomes `unavailable` without dropping the
/// row or failing the whole list.
pub async fn list_draft_summaries(
    ctx: &ApiContext,
    kind: DefinitionKind,
    definition_id: Option<&str>,
    limit: Option<usize>,
    offset: Option<usize>,
) -> ApiResult<Vec<DraftSummary>> {
    use futures::StreamExt;

    let mut docs = load_draft_docs(ctx, kind, definition_id).await?;
    docs.sort_by(|a, b| {
        b.updated_at()
            .cmp(&a.updated_at())
            .then_with(|| a.id().cmp(&b.id()))
    });
    let skip = offset.unwrap_or(0);
    let docs: Vec<DraftDoc> = docs
        .into_iter()
        .skip(skip)
        .take(limit.unwrap_or(usize::MAX))
        .collect();

    const VALIDATION_CONCURRENCY: usize = 4;
    let mut summaries: Vec<(usize, DraftSummary)> = futures::stream::iter(
        docs.into_iter().enumerate().map(|(idx, doc)| async move {
            let validation = doc.validate(ctx).await;
            (
                idx,
                DraftSummary {
                    id: doc.id(),
                    name: doc.name(),
                    updated_at: doc.updated_at(),
                    validation,
                },
            )
        }),
    )
    .buffer_unordered(VALIDATION_CONCURRENCY)
    .collect()
    .await;
    summaries.sort_by_key(|(idx, _)| *idx);
    Ok(summaries.into_iter().map(|(_, summary)| summary).collect())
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
            let impact = crate::infra::dependency::apply_write_impact(
                ctx,
                DefinitionKind::Agent,
                id,
                "saved",
            )
            .await?;
            let _ = delete_draft(ctx, kind, id).await;
            Ok(PromotionOutcome { warnings, impact })
        }
        DefinitionKind::Node => {
            let draft = crate::template::node_draft::get_draft(ctx, id).await?;
            crate::template::node_template::validate_template_full(&draft)?;
            preserve_formal_snapshot(ctx, DefinitionKind::Node, id, "pre-promote").await?;
            let impact = crate::template::node_template::save_node_template(ctx, &draft).await?;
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
            let impact = crate::trigger::template::save(ctx, &draft).await?;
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
/// pinned to it, or when any formal workflow node carries a typed
/// sub-workflow or triggered-workflow reference pinned to it. A node
/// template version is in use when any formal workflow node carries a
/// typed node-template reference pinned to it, and a trigger template
/// version likewise through typed trigger references. An agent
/// version is in use when a stored agent execution record was pinned
/// to it.
pub(crate) async fn version_pin_in_use(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    label: &str,
) -> ApiResult<bool> {
    use wf_storage::adapter::execution::WorkflowExecutionListOptions;
    use wf_types::node::NodeReferenceKind;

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
    let reference_kind = match kind {
        DefinitionKind::Workflow => None,
        DefinitionKind::Node => Some(NodeReferenceKind::NodeTemplate),
        DefinitionKind::Trigger => Some(NodeReferenceKind::TriggerTemplate),
        DefinitionKind::Agent => {
            let records = ctx
                .storage
                .agent_execution
                .list(Some(
                    wf_storage::adapter::agent_execution::AgentExecutionListOptions {
                        definition_id_filter: Some(id.to_string()),
                        ..Default::default()
                    },
                ))
                .await?;
            return Ok(records
                .iter()
                .any(|record| record.definition_version.as_deref() == Some(label)));
        }
    };
    let workflows = ctx.storage.workflow.list(None).await?;
    Ok(workflows.iter().any(|workflow| {
        workflow.nodes.iter().any(|node| {
            node.references.iter().any(|reference| {
                let kind_matches = match reference_kind {
                    Some(expected) => reference.kind() == expected,
                    None => matches!(
                        reference.kind(),
                        NodeReferenceKind::SubWorkflow | NodeReferenceKind::TriggeredWorkflow
                    ),
                };
                kind_matches && reference.id() == id && reference.version() == Some(label)
            })
        })
    }))
}

/// List snapshot summaries of one definition in storage order (newest
/// first), for pruning.
async fn list_snapshot_summaries(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<Vec<wf_types::VersionSummary>> {
    let summaries = match kind {
        DefinitionKind::Workflow => ctx.storage.workflow.list_versions(id).await?,
        DefinitionKind::Agent => ctx.storage.agent.list_versions(id).await?,
        DefinitionKind::Node => ctx.storage.node_template.list_versions(id).await?,
        DefinitionKind::Trigger => ctx.storage.trigger_template.list_versions(id).await?,
    };
    Ok(summaries)
}

/// Delete one snapshot of one definition.
async fn delete_snapshot(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    label: &str,
) -> ApiResult<bool> {
    let deleted = match kind {
        DefinitionKind::Workflow => ctx.storage.workflow.delete_version(id, label).await?,
        DefinitionKind::Agent => ctx.storage.agent.delete_version(id, label).await?,
        DefinitionKind::Node => ctx.storage.node_template.delete_version(id, label).await?,
        DefinitionKind::Trigger => {
            ctx.storage
                .trigger_template
                .delete_version(id, label)
                .await?
        }
    };
    Ok(deleted)
}

/// Prune snapshots of one definition under a retention policy.
///
/// Summaries arrive newest first. A snapshot is protected — never
/// deleted — when it is the current formal version, the newest of its
/// kind, or pinned by a formal reference or execution record. Beyond
/// the protected set, release snapshots past the keep count and
/// automatic snapshots past the keep count or age cap are deleted.
/// Returns the deleted labels in the order they were removed, for
/// audit; the returned list is exactly what was deleted.
pub async fn prune_definition_versions(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    policy: &wf_types::SnapshotPrunePolicy,
) -> ApiResult<Vec<String>> {
    let summaries = list_snapshot_summaries(ctx, kind, id).await?;
    if summaries.is_empty() {
        return Ok(Vec::new());
    }
    let current_label = load_formal_snapshot(ctx, kind, id)
        .await?
        .and_then(|formal| formal.business_version());
    let latest_release = summaries
        .iter()
        .find(|s| s.snapshot_kind == wf_types::SnapshotKind::Release)
        .map(|s| s.label.clone());
    let latest_automatic = summaries
        .iter()
        .find(|s| s.snapshot_kind == wf_types::SnapshotKind::Automatic)
        .map(|s| s.label.clone());
    let now = wf_common::now();
    let automatic_keep = policy.automatic_keep_limit();
    let mut release_seen = 0usize;
    let mut automatic_seen = 0usize;
    let mut deleted = Vec::new();
    for summary in &summaries {
        let is_latest = (summary.snapshot_kind == wf_types::SnapshotKind::Release
            && latest_release.as_deref() == Some(summary.label.as_str()))
            || (summary.snapshot_kind == wf_types::SnapshotKind::Automatic
                && latest_automatic.as_deref() == Some(summary.label.as_str()));
        // The newest of a kind is protected but still occupies a keep
        // slot, so a keep count bounds the total retained per kind;
        // current-version and pinned snapshots survive on top of it.
        let protected_other = current_label.as_deref() == Some(summary.label.as_str())
            || version_pin_in_use(ctx, kind, id, &summary.label).await?;
        if protected_other && !is_latest {
            continue;
        }
        let deletable = match summary.snapshot_kind {
            wf_types::SnapshotKind::Release => {
                release_seen += 1;
                !is_latest
                    && match policy.release_keep {
                        Some(keep) => release_seen > keep,
                        None => false,
                    }
            }
            wf_types::SnapshotKind::Automatic => {
                automatic_seen += 1;
                !is_latest
                    && (automatic_seen > automatic_keep
                        || policy
                            .automatic_max_age_ms
                            .is_some_and(|max_age| now - summary.snapshot_created_at > max_age))
            }
        };
        if deletable && delete_snapshot(ctx, kind, id, &summary.label).await? {
            deleted.push(summary.label.clone());
        }
    }
    Ok(deleted)
}

/// Opportunistic automatic-snapshot trim after a manual release save:
/// keeps the automatic history bounded without an operator calling
/// prune. Failures are logged, never raised — the release snapshot
/// already landed and must not be reported as failed.
pub(crate) async fn opportunistic_prune(ctx: &ApiContext, kind: DefinitionKind, id: &str) {
    if let Err(error) =
        prune_definition_versions(ctx, kind, id, &wf_types::SnapshotPrunePolicy::default()).await
    {
        tracing::warn!(
            kind = kind.as_str(),
            id = %id,
            error = %error,
            "opportunistic snapshot prune failed after manual version save"
        );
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

#[cfg(test)]
mod prune_tests {
    use super::*;
    use std::sync::Arc;
    use wf_storage::adapter::workflow::WorkflowStorageAdapter;
    use wf_storage::context::StorageContext;

    fn workflow(id: &str, version: &str) -> wf_types::WorkflowDefinition {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": format!("workflow {id}"),
            "version": version,
            "nodes": [
                {"id": "s", "node_type": "START"},
                {"id": "e", "node_type": "END"},
            ],
            "edges": [
                {"id": "e1", "source_node_id": "s", "target_node_id": "e", "type": "DEFAULT"},
            ],
            "created_at": 1000,
            "updated_at": 1000,
        }))
        .expect("test workflow parses")
    }

    async fn save_snapshot(
        ctx: &ApiContext,
        label: &str,
        kind: wf_types::SnapshotKind,
        version: &str,
    ) {
        ctx.storage
            .workflow
            .save_version(
                "wf-prune",
                label,
                kind,
                "test",
                &workflow("wf-prune", version),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }

    /// Excess snapshots are deleted exactly as reported; the current
    /// formal version, pinned versions, and the newest of each kind
    /// survive every policy, including keep-count zero.
    #[tokio::test]
    async fn prune_deletes_excess_and_protects_current_pinned_and_latest() {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            std::sync::Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ));
        let formal = workflow("wf-prune", "1.0.0");
        ctx.storage.workflow.save(&formal).await.unwrap();
        for label in ["0.9.0", "1.0.0", "1.1.0", "2.0.0"] {
            save_snapshot(&ctx, label, wf_types::SnapshotKind::Release, label).await;
        }
        for label in ["auto-1", "auto-2", "auto-3"] {
            save_snapshot(&ctx, label, wf_types::SnapshotKind::Automatic, "1.0.0").await;
        }
        // A second formal workflow pins release 1.1.0.
        let mut pinner = workflow("wf-pinner", "1.0.0");
        pinner.nodes[0].references = vec![wf_types::node::NodeReference::SubWorkflow {
            id: "wf-prune".to_string(),
            version: Some("1.1.0".to_string()),
        }];
        ctx.storage.workflow.save(&pinner).await.unwrap();

        let policy = wf_types::SnapshotPrunePolicy {
            release_keep: Some(0),
            automatic_keep: Some(2),
            automatic_max_age_ms: None,
        };
        let deleted =
            prune_definition_versions(&ctx, DefinitionKind::Workflow, "wf-prune", &policy)
                .await
                .unwrap();
        assert_eq!(deleted.len(), 2, "deleted: {deleted:?}");
        assert!(deleted.contains(&"0.9.0".to_string()), "{deleted:?}");
        assert!(deleted.contains(&"auto-1".to_string()), "{deleted:?}");

        let remaining = list_snapshot_summaries(&ctx, DefinitionKind::Workflow, "wf-prune")
            .await
            .unwrap();
        let labels: Vec<&str> = remaining.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["auto-3", "auto-2", "2.0.0", "1.1.0", "1.0.0"],
            "protected snapshots survive: {labels:?}"
        );

        // An age cap deletes every unprotected automatic snapshot,
        // however recent, while the newest automatic stays protected.
        let aged = wf_types::SnapshotPrunePolicy {
            release_keep: None,
            automatic_keep: None,
            automatic_max_age_ms: Some(-1),
        };
        let deleted = prune_definition_versions(&ctx, DefinitionKind::Workflow, "wf-prune", &aged)
            .await
            .unwrap();
        assert_eq!(deleted, vec!["auto-2"]);
    }

    /// The default policy keeps the newest 50 automatic snapshots (the
    /// opportunistic trim after manual release saves uses it).
    #[tokio::test]
    async fn default_policy_bounds_automatic_snapshots_at_fifty() {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            std::sync::Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ));
        let formal = workflow("wf-prune", "1.0.0");
        ctx.storage.workflow.save(&formal).await.unwrap();
        for index in 0..51 {
            save_snapshot(
                &ctx,
                &format!("auto-{index:03}"),
                wf_types::SnapshotKind::Automatic,
                "1.0.0",
            )
            .await;
        }
        opportunistic_prune(&ctx, DefinitionKind::Workflow, "wf-prune").await;
        let remaining = list_snapshot_summaries(&ctx, DefinitionKind::Workflow, "wf-prune")
            .await
            .unwrap();
        assert_eq!(remaining.len(), 50);
        assert_eq!(remaining[0].label, "auto-050");
        assert_eq!(remaining[49].label, "auto-001");
    }
}
