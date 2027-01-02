//! Portable definition config envelopes, preview, and import.
//!
//! A portable config never contains storage revisions, timestamps, layout,
//! publishing state, lineage, or credentials. Imports either create a new
//! definition or replace a draft; formal replacement stays on the guarded
//! replace endpoint.

use serde::{Deserialize, Serialize};

use crate::definition::draft::DefinitionKind;
use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

pub const API_VERSION: &str = "wf.resource/v1";

const EXCLUDED_KEYS: &[&str] = &[
    "revision",
    "created_at",
    "updated_at",
    "layout",
    "published",
    "derived_from",
    "usage",
    "downloads",
    "featured",
];

const SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "secret",
    "password",
    "authorization",
    "access_token",
    "refresh_token",
    "auth_token",
    "credential",
    "credentials",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionConfigEnvelope {
    pub api_version: String,
    pub kind: String,
    pub id: String,
    pub source: ConfigSource,
    pub base_revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_revision: Option<u64>,
    pub spec: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConfigSource {
    Formal,
    Draft,
}

impl ConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Formal => "formal",
            Self::Draft => "draft",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    Create,
    Draft,
}

impl ImportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Draft => "draft",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportConfigRequest {
    pub envelope: DefinitionConfigEnvelope,
    pub mode: ImportMode,
    #[serde(default, alias = "targetId")]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportPreview {
    pub kind: String,
    pub source_id: String,
    pub target_id: String,
    pub name: String,
    pub exists: bool,
    pub mode: ImportMode,
    pub can_apply: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub conflict: Option<String>,
    pub base_revision: u64,
    pub current_revision: u64,
    pub draft_revision: Option<u64>,
    pub current_draft_revision: Option<u64>,
    pub impact: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub kind: String,
    pub resource_id: String,
    pub source_id: String,
    pub mode: ImportMode,
    pub draft_revision: Option<u64>,
    pub warnings: Vec<String>,
    pub impact: Option<serde_json::Value>,
}

fn kind_label(kind: DefinitionKind) -> &'static str {
    kind.as_str()
}

fn parse_kind(kind: &str) -> ApiResult<DefinitionKind> {
    match kind {
        "workflow" => Ok(DefinitionKind::Workflow),
        "agent" => Ok(DefinitionKind::Agent),
        "node" => Ok(DefinitionKind::Node),
        "trigger" => Ok(DefinitionKind::Trigger),
        other => Err(ApiError::Validation(format!(
            "unsupported definition kind: {other}"
        ))),
    }
}

fn normalize_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let lower = key.to_ascii_lowercase();
                if EXCLUDED_KEYS.contains(&key.as_str()) || SECRET_KEYS.contains(&lower.as_str()) {
                    map.remove(&key);
                } else if let Some(child) = map.get_mut(&key) {
                    normalize_value(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_value(item);
            }
        }
        _ => {}
    }
}

fn normalize_to_spec(value: serde_json::Value) -> ApiResult<serde_json::Value> {
    let mut spec = value;
    normalize_value(&mut spec);
    if !spec.is_object() {
        return Err(ApiError::Validation(
            "definition spec must be a JSON object".into(),
        ));
    }
    Ok(spec)
}

fn generated_id(kind: DefinitionKind) -> String {
    let prefix = match kind {
        DefinitionKind::Workflow => "wf",
        DefinitionKind::Agent => "agent",
        DefinitionKind::Node => "node",
        DefinitionKind::Trigger => "trigger",
    };
    format!("{prefix}-{}", wf_common::generate_id())
}

async fn formal_exists(ctx: &ApiContext, kind: DefinitionKind, id: &str) -> ApiResult<bool> {
    match kind {
        DefinitionKind::Workflow => crate::workflow::workflow_exists(ctx, id).await,
        DefinitionKind::Agent => {
            Ok(crate::template::template_library::get_agent_template(ctx, id).is_ok())
        }
        DefinitionKind::Node => {
            match crate::template::node_template::get_node_template(&ctx.storage, id).await {
                Ok(_) => Ok(true),
                Err(ApiError::NotFound { .. }) => Ok(false),
                Err(err) => Err(err),
            }
        }
        DefinitionKind::Trigger => match crate::trigger::template::get(ctx, id).await {
            Ok(_) => Ok(true),
            Err(ApiError::NotFound { .. }) => Ok(false),
            Err(err) => Err(err),
        },
    }
}

async fn formal_revision(ctx: &ApiContext, kind: DefinitionKind, id: &str) -> ApiResult<u64> {
    match kind {
        DefinitionKind::Workflow => match crate::workflow::get_workflow(ctx, id).await {
            Ok(workflow) => Ok(workflow.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
        DefinitionKind::Agent => {
            match crate::template::template_library::get_agent_template(ctx, id) {
                Ok(template) => Ok(template.definition.revision),
                Err(ApiError::NotFound { .. }) => Ok(0),
                Err(err) => Err(err),
            }
        }
        DefinitionKind::Node => {
            match crate::template::node_template::get_node_template(&ctx.storage, id).await {
                Ok(template) => Ok(template.revision),
                Err(ApiError::NotFound { .. }) => Ok(0),
                Err(err) => Err(err),
            }
        }
        DefinitionKind::Trigger => match crate::trigger::template::get(ctx, id).await {
            Ok(template) => Ok(template.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
    }
}

async fn draft_spec_and_revision(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<Option<(u64, serde_json::Value)>> {
    let draft: Option<(u64, serde_json::Value)> = match kind {
        DefinitionKind::Workflow => match crate::workflow::draft::get_draft(ctx, id).await {
            Ok(draft) => Some((draft.revision, serde_json::to_value(&draft)?)),
            Err(ApiError::NotFound { .. }) => None,
            Err(err) => return Err(err),
        },
        DefinitionKind::Agent => match crate::agent::agent_draft::get_draft(ctx, id).await {
            Ok(draft) => {
                let entry = crate::template::template_library::library_entry(&ctx.registries, &draft);
                Some((draft.revision, serde_json::to_value(&entry)?))
            }
            Err(ApiError::NotFound { .. }) => None,
            Err(err) => return Err(err),
        },
        DefinitionKind::Node => match crate::template::node_draft::get_draft(ctx, id).await {
            Ok(draft) => Some((draft.revision, serde_json::to_value(&draft)?)),
            Err(ApiError::NotFound { .. }) => None,
            Err(err) => return Err(err),
        },
        DefinitionKind::Trigger => match crate::trigger::trigger_draft::get_draft(ctx, id).await {
            Ok(draft) => Some((draft.revision, serde_json::to_value(&draft)?)),
            Err(ApiError::NotFound { .. }) => None,
            Err(err) => return Err(err),
        },
    };
    Ok(draft)
}

async fn draft_revision_of(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
) -> ApiResult<Option<u64>> {
    Ok(draft_spec_and_revision(ctx, kind, id).await?.map(|(rev, _)| rev))
}

/// Build a portable envelope from the stored formal definition or draft.
pub async fn export_definition_config(
    ctx: &ApiContext,
    kind: &str,
    id: &str,
    source: ConfigSource,
) -> ApiResult<DefinitionConfigEnvelope> {
    let kind = parse_kind(kind)?;
    match source {
        ConfigSource::Formal => {
            let raw = match kind {
                DefinitionKind::Workflow => {
                    serde_json::to_value(crate::workflow::get_workflow(ctx, id).await?)?
                }
                DefinitionKind::Agent => serde_json::to_value(
                    crate::template::template_library::get_agent_template(ctx, id)?,
                )?,
                DefinitionKind::Node => {
                    serde_json::to_value(crate::template::node_template::get_node_template(&ctx.storage, id).await?)?
                }
                DefinitionKind::Trigger => {
                    serde_json::to_value(crate::trigger::template::get(ctx, id).await?)?
                }
            };
            let base_revision = formal_revision(ctx, kind, id).await?;
            Ok(DefinitionConfigEnvelope {
                api_version: API_VERSION.to_string(),
                kind: kind_label(kind).to_string(),
                id: id.to_string(),
                source: ConfigSource::Formal,
                base_revision,
                draft_revision: None,
                spec: normalize_to_spec(raw)?,
            })
        }
        ConfigSource::Draft => {
            let owner = match kind {
                DefinitionKind::Workflow => crate::workflow::draft::draft_owner_id(ctx, id).await?,
                _ => id.to_string(),
            };
            let Some((draft_revision, raw)) = draft_spec_and_revision(ctx, kind, id).await? else {
                return Err(ApiError::not_found("definition_draft", id));
            };
            let base_revision = formal_revision(ctx, kind, &owner).await?;
            Ok(DefinitionConfigEnvelope {
                api_version: API_VERSION.to_string(),
                kind: kind_label(kind).to_string(),
                id: owner,
                source: ConfigSource::Draft,
                base_revision,
                draft_revision: Some(draft_revision),
                spec: normalize_to_spec(raw)?,
            })
        }
    }
}

struct ParsedDefinition {
    name: String,
}

fn inject_zero_fields(spec: &mut serde_json::Value, kind: DefinitionKind) -> ApiResult<()> {
    let Some(obj) = spec.as_object_mut() else {
        return Err(ApiError::Validation(
            "definition spec must be a JSON object".into(),
        ));
    };
    match kind {
        DefinitionKind::Workflow | DefinitionKind::Node | DefinitionKind::Trigger => {
            obj.insert("revision".into(), serde_json::json!(0));
            obj.insert("created_at".into(), serde_json::json!(0));
            obj.insert("updated_at".into(), serde_json::json!(0));
        }
        DefinitionKind::Agent => {
            if let Some(definition) = obj
                .get_mut("definition")
                .and_then(|value| value.as_object_mut())
            {
                definition.insert("revision".into(), serde_json::json!(0));
                definition.insert("created_at".into(), serde_json::json!(0));
                definition.insert("updated_at".into(), serde_json::json!(0));
            }
        }
    }
    Ok(())
}

fn parse_spec(
    envelope: &DefinitionConfigEnvelope,
    kind: DefinitionKind,
    target_id: &str,
) -> ApiResult<ParsedDefinition> {
    if envelope.api_version != API_VERSION {
        return Err(ApiError::Validation(format!(
            "unsupported apiVersion '{}'; expected '{API_VERSION}'",
            envelope.api_version
        )));
    }
    if envelope.kind != kind_label(kind) {
        return Err(ApiError::Validation(format!(
            "config kind '{}' does not match route kind '{}'",
            envelope.kind,
            kind_label(kind)
        )));
    }
    let mut spec = envelope.spec.clone();
    if !spec.is_object() {
        return Err(ApiError::Validation(
            "definition spec must be a JSON object".into(),
        ));
    }
    let _ = normalize_to_spec(spec.clone())?;
    inject_zero_fields(&mut spec, kind)?;
    let name = spec
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    match kind {
        DefinitionKind::Workflow => {
            let mut workflow: wf_types::WorkflowDefinition =
                serde_json::from_value(spec).map_err(|err| {
                    ApiError::Validation(format!("invalid workflow config spec: {err}"))
                })?;
            workflow.id = target_id.to_string();
            workflow.revision = 0;
            workflow.created_at = 0;
            workflow.updated_at = 0;
            workflow.layout = None;
            crate::workflow::draft::validate_draft_parse(&workflow)?;
        }
        DefinitionKind::Agent => {
            let mut template: wf_types::agent::AgentTemplate =
                serde_json::from_value(spec).map_err(|err| {
                    ApiError::Validation(format!("invalid agent config spec: {err}"))
                })?;
            template.id = target_id.to_string();
            template.definition.id = target_id.to_string();
            template.definition.revision = 0;
            template.definition.created_at = 0;
            template.definition.updated_at = 0;
            if template.name.trim().is_empty() {
                return Err(ApiError::Validation(
                    "draft agent name must not be empty".into(),
                ));
            }
        }
        DefinitionKind::Node => {
            let mut template: wf_types::NodeTemplateStorageMetadata =
                serde_json::from_value(spec).map_err(|err| {
                    ApiError::Validation(format!("invalid node config spec: {err}"))
                })?;
            template.id = target_id.to_string();
            template.revision = 0;
            template.created_at = 0;
            template.updated_at = 0;
            template.derived_from = None;
            crate::template::node_draft::validate_draft_parse(&template)?;
        }
        DefinitionKind::Trigger => {
            let mut template: wf_types::TriggerTemplateStorageMetadata =
                serde_json::from_value(spec).map_err(|err| {
                    ApiError::Validation(format!("invalid trigger config spec: {err}"))
                })?;
            template.id = target_id.to_string();
            template.revision = 0;
            template.created_at = 0;
            template.updated_at = 0;
            template.derived_from = None;
            crate::trigger::trigger_draft::validate_draft_parse(&template)?;
        }
    }
    Ok(ParsedDefinition { name })
}

/// Full validation for create imports. Returns blocking errors and warnings.
async fn validate_for_create(
    ctx: &ApiContext,
    envelope: &DefinitionConfigEnvelope,
    target_id: &str,
    kind: DefinitionKind,
) -> ApiResult<(Vec<String>, Vec<String>)> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut spec = envelope.spec.clone();
    inject_zero_fields(&mut spec, kind)?;
    match kind {
        DefinitionKind::Workflow => {
            let mut workflow: wf_types::WorkflowDefinition = serde_json::from_value(spec)
                .map_err(|err| ApiError::Validation(format!("invalid workflow config spec: {err}")))?;
            workflow.id = target_id.to_string();
            workflow.layout = None;
            match crate::workflow::validation::validate_workflow_for_publish(ctx, &workflow).await {
                Ok(issues) => {
                    warnings.extend(issues.into_iter().map(|i| format!("{}: {}", i.field, i.message)));
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        DefinitionKind::Agent => {
            let mut template: wf_types::agent::AgentTemplate = serde_json::from_value(spec)
                .map_err(|err| ApiError::Validation(format!("invalid agent config spec: {err}")))?;
            template.id = target_id.to_string();
            template.definition.id = target_id.to_string();
            match crate::template::template_library::validate_agent_template_definition(ctx, &template).await {
                Ok(issues) => warnings.extend(issues.into_iter().map(|i| format!("{}: {}", i.field, i.message))),
                Err(err) => errors.push(err.to_string()),
            }
        }
        DefinitionKind::Node => {
            let mut template: wf_types::NodeTemplateStorageMetadata = serde_json::from_value(spec)
                .map_err(|err| ApiError::Validation(format!("invalid node config spec: {err}")))?;
            template.id = target_id.to_string();
            if let Err(err) = crate::template::node_template::validate_template_full(&template) {
                errors.push(err.to_string());
            }
        }
        DefinitionKind::Trigger => {
            let mut template: wf_types::TriggerTemplateStorageMetadata = serde_json::from_value(spec)
                .map_err(|err| ApiError::Validation(format!("invalid trigger config spec: {err}")))?;
            template.id = target_id.to_string();
            if let Err(err) = crate::trigger::template::validate_formal_save(ctx, &template).await {
                errors.push(err.to_string());
            }
        }
    }
    Ok((errors, warnings))
}

async fn preview_impact(
    ctx: &ApiContext,
    kind: DefinitionKind,
    target_id: &str,
) -> Option<serde_json::Value> {
    let dep_kind = match kind {
        DefinitionKind::Node => crate::infra::dependency::DependencyKind::Node,
        DefinitionKind::Trigger => crate::infra::dependency::DependencyKind::Trigger,
        _ => {
            let _ = (ctx, target_id);
            return None;
        }
    };
    match crate::infra::dependency::check_update_impact(ctx, dep_kind, target_id).await {
        Ok(report) => serde_json::to_value(report).ok(),
        Err(_) => None,
    }
}

/// Compute the import outcome without writing anything, taking no lease, and
/// emitting no events.
pub async fn preview_import_config(
    ctx: &ApiContext,
    request: &ImportConfigRequest,
) -> ApiResult<ImportPreview> {
    let envelope = &request.envelope;
    let kind = parse_kind(&envelope.kind)?;
    let source_id = envelope.id.clone();
    let target_id = match request.mode {
        ImportMode::Create => request
            .target_id
            .clone()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| generated_id(kind)),
        ImportMode::Draft => envelope.id.clone(),
    };
    if target_id.trim().is_empty() {
        return Err(ApiError::Validation("target_id must not be empty".into()));
    }
    let parsed = match parse_spec(envelope, kind, &target_id) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Ok(ImportPreview {
                kind: kind_label(kind).to_string(),
                source_id,
                target_id,
                name: String::new(),
                exists: false,
                mode: request.mode,
                can_apply: false,
                errors: vec![err.to_string()],
                warnings: Vec::new(),
                conflict: None,
                base_revision: envelope.base_revision,
                current_revision: 0,
                draft_revision: envelope.draft_revision,
                current_draft_revision: None,
                impact: None,
            });
        }
    };
    let exists = formal_exists(ctx, kind, &target_id).await?;
    let current_revision = formal_revision(ctx, kind, &target_id).await?;
    let current_draft_revision = draft_revision_of(ctx, kind, &target_id).await?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut conflict = None;
    match request.mode {
        ImportMode::Create => {
            if exists {
                conflict = Some(format!("target_id '{}' already exists", target_id));
            }
            let (validation_errors, validation_warnings) =
                validate_for_create(ctx, envelope, &target_id, kind).await?;
            errors.extend(validation_errors);
            warnings.extend(validation_warnings);
        }
        ImportMode::Draft => {
            if !exists {
                conflict = Some(format!(
                    "target definition '{}' does not exist; draft import requires an existing formal definition",
                    target_id
                ));
            } else if envelope.base_revision != current_revision {
                conflict = Some(format!(
                    "formal revision mismatch: config is based on {}, current revision is {}",
                    envelope.base_revision, current_revision
                ));
            } else {
                match (envelope.source, current_draft_revision, envelope.draft_revision) {
                    (ConfigSource::Draft, None, _) => {
                        conflict = Some(
                            "the source draft no longer exists; export the formal definition to start a new draft"
                                .to_string(),
                        );
                    }
                    (ConfigSource::Draft, Some(current), Some(rev)) if rev == current => {}
                    (ConfigSource::Draft, Some(current), Some(rev)) => {
                        conflict = Some(format!(
                            "draft revision mismatch: config is based on draft {rev}, current draft is {current}"
                        ));
                    }
                    (ConfigSource::Draft, Some(_), None) => {
                        conflict = Some("draft config is missing draftRevision".to_string());
                    }
                    (ConfigSource::Formal, Some(current), _) => {
                        conflict = Some(format!(
                            "a draft already exists at revision {current}; export the draft before importing"
                        ));
                    }
                    (ConfigSource::Formal, None, _) => {}
                }
            }
            if let Err(err) = parse_spec(envelope, kind, &target_id) {
                warnings.push(err.to_string());
            } else {
                let mut spec = envelope.spec.clone();
                inject_zero_fields(&mut spec, kind)?;
                match kind {
                    DefinitionKind::Workflow => {
                        if let Ok(workflow) = serde_json::from_value::<wf_types::WorkflowDefinition>(spec) {
                            match crate::workflow::validation::validate_workflow_for_publish(ctx, &workflow).await {
                                Ok(issues) => warnings.extend(issues.into_iter().map(|i| format!("{}: {}", i.field, i.message))),
                                Err(err) => warnings.push(err.to_string()),
                            }
                        }
                    }
                    DefinitionKind::Agent => {
                        if let Ok(template) = serde_json::from_value::<wf_types::agent::AgentTemplate>(spec) {
                            match crate::template::template_library::validate_agent_template_definition(ctx, &template).await {
                                Ok(issues) => warnings.extend(issues.into_iter().map(|i| format!("{}: {}", i.field, i.message))),
                                Err(err) => warnings.push(err.to_string()),
                            }
                        }
                    }
                    DefinitionKind::Node => {
                        if let Ok(template) = serde_json::from_value::<wf_types::NodeTemplateStorageMetadata>(spec) {
                            if let Err(err) = crate::template::node_template::validate_template_full(&template) {
                                warnings.push(err.to_string());
                            }
                        }
                    }
                    DefinitionKind::Trigger => {
                        if let Ok(template) = serde_json::from_value::<wf_types::TriggerTemplateStorageMetadata>(spec) {
                            if let Err(err) = crate::trigger::template::validate_formal_save(ctx, &template).await {
                                warnings.push(err.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    let impact = preview_impact(ctx, kind, &target_id).await;
    let can_apply = conflict.is_none() && (request.mode == ImportMode::Draft || errors.is_empty());
    Ok(ImportPreview {
        kind: kind_label(kind).to_string(),
        source_id,
        target_id: target_id.clone(),
        name: parsed.name,
        exists,
        mode: request.mode,
        can_apply,
        errors,
        warnings,
        conflict,
        base_revision: envelope.base_revision,
        current_revision,
        draft_revision: envelope.draft_revision,
        current_draft_revision,
        impact,
    })
}

/// Apply a previewed config import. The caller must have already verified an
/// editing lease for the target definition when mode is `draft`.
pub async fn import_definition_config(
    ctx: &ApiContext,
    request: &ImportConfigRequest,
) -> ApiResult<ImportResult> {
    let preview = preview_import_config(ctx, request).await?;
    if !preview.can_apply {
        if let Some(conflict) = preview.conflict {
            return Err(ApiError::Conflict(conflict));
        }
        return Err(ApiError::Validation(preview.errors.join("; ")));
    }
    let kind = parse_kind(&request.envelope.kind)?;
    let target_id = preview.target_id.clone();
    let mut spec = request.envelope.spec.clone();
    inject_zero_fields(&mut spec, kind)?;
    match request.mode {
        ImportMode::Create => {
            if formal_exists(ctx, kind, &target_id).await? {
                return Err(ApiError::already_exists(kind_label(kind), &target_id));
            }
            let impact = match kind {
                DefinitionKind::Workflow => {
                    let mut workflow: wf_types::WorkflowDefinition = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid workflow config spec: {err}")))?;
                    workflow.id = target_id.clone();
                    workflow.layout = None;
                    let report = crate::workflow::save_workflow_with_impact(ctx, &workflow).await?;
                    Some(serde_json::to_value(report)?)
                }
                DefinitionKind::Agent => {
                    let mut template: wf_types::agent::AgentTemplate = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid agent config spec: {err}")))?;
                    template.id = target_id.clone();
                    template.definition.id = target_id.clone();
                    let report = crate::template::template_library::register_agent_template(ctx, &template).await?;
                    Some(serde_json::to_value(report)?)
                }
                DefinitionKind::Node => {
                    let mut template: wf_types::NodeTemplateStorageMetadata = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid node config spec: {err}")))?;
                    template.id = target_id.clone();
                    template.derived_from = None;
                    let report = crate::template::node_template::save_node_template(ctx, &template).await?;
                    Some(serde_json::to_value(report)?)
                }
                DefinitionKind::Trigger => {
                    let mut template: wf_types::TriggerTemplateStorageMetadata = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid trigger config spec: {err}")))?;
                    template.id = target_id.clone();
                    template.derived_from = None;
                    let report = crate::trigger::template::save(ctx, &template).await?;
                    Some(serde_json::to_value(report)?)
                }
            };
            Ok(ImportResult {
                kind: kind_label(kind).to_string(),
                resource_id: target_id,
                source_id: request.envelope.id.clone(),
                mode: request.mode,
                draft_revision: None,
                warnings: preview.warnings,
                impact,
            })
        }
        ImportMode::Draft => {
            let draft_revision = match kind {
                DefinitionKind::Workflow => {
                    let mut workflow: wf_types::WorkflowDefinition = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid workflow config spec: {err}")))?;
                    workflow.id = target_id.clone();
                    workflow.layout = None;
                    crate::workflow::draft::save_draft(ctx, &workflow).await?;
                    draft_revision_of(ctx, kind, &target_id).await?
                }
                DefinitionKind::Agent => {
                    let mut template: wf_types::agent::AgentTemplate = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid agent config spec: {err}")))?;
                    template.id = target_id.clone();
                    template.definition.id = target_id.clone();
                    let definition = crate::template::template_library::template_definition(&template);
                    crate::agent::agent_draft::save_draft(ctx, &definition).await?;
                    draft_revision_of(ctx, kind, &target_id).await?
                }
                DefinitionKind::Node => {
                    let mut template: wf_types::NodeTemplateStorageMetadata = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid node config spec: {err}")))?;
                    template.id = target_id.clone();
                    crate::template::node_draft::save_draft(ctx, &template).await?;
                    draft_revision_of(ctx, kind, &target_id).await?
                }
                DefinitionKind::Trigger => {
                    let mut template: wf_types::TriggerTemplateStorageMetadata = serde_json::from_value(spec)
                        .map_err(|err| ApiError::Validation(format!("invalid trigger config spec: {err}")))?;
                    template.id = target_id.clone();
                    crate::trigger::trigger_draft::save_draft(ctx, &template).await?;
                    draft_revision_of(ctx, kind, &target_id).await?
                }
            };
            Ok(ImportResult {
                kind: kind_label(kind).to_string(),
                resource_id: target_id,
                source_id: request.envelope.id.clone(),
                mode: request.mode,
                draft_revision,
                warnings: preview.warnings,
                impact: None,
            })
        }
    }
}
