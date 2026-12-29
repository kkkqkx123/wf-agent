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
    snapshot: &FormalSnapshot,
) -> ApiResult<()> {
    match snapshot {
        FormalSnapshot::Workflow(definition) => {
            ctx.storage
                .workflow
                .save_version(id, label, definition)
                .await?
        }
        FormalSnapshot::Agent(definition) => {
            ctx.storage
                .agent
                .save_version(id, label, definition)
                .await?
        }
        FormalSnapshot::Node(definition) => {
            ctx.storage
                .node_template
                .save_version(id, label, definition)
                .await?
        }
        FormalSnapshot::Trigger(definition) => {
            ctx.storage
                .trigger_template
                .save_version(id, label, definition)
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
    while snapshot_exists(ctx, kind, id, &candidate).await? {
        counter += 1;
        candidate = format!("{base}-{stamp}-{counter}");
    }
    save_formal_snapshot(ctx, id, &candidate, &formal).await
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
