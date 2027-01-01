use std::collections::HashSet;

use wf_core::registry::Registry;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::node_template::{NodeTemplateListOptions, NodeTemplateStorageAdapter};
use wf_storage::context::StorageContext;
use wf_types::NodeTemplateStorageMetadata;

use crate::infra::error::ApiError;
use crate::not_found;

fn validate_template(template: &NodeTemplateStorageMetadata) -> crate::ApiResult<()> {
    if template.name.trim().is_empty() {
        return Err(ApiError::Validation("name: required".to_string()));
    }
    if template.node_type.trim().is_empty() {
        return Err(ApiError::Validation("node_type: required".to_string()));
    }
    wf_types::validate_business_version(template.version.as_deref())
        .map_err(ApiError::Validation)?;
    Ok(())
}

/// The full formal-save validation gate, shared by the formal save and by
/// manual version snapshots so a snapshot can never hold a document the
/// formal save would reject.
pub(crate) fn validate_template_full(
    template: &NodeTemplateStorageMetadata,
) -> crate::ApiResult<()> {
    validate_template(template)?;
    let dry_run = validate_node_template_dry_run(template);
    if !dry_run.is_valid() {
        let detail = dry_run
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.field, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ApiError::Validation(detail));
    }
    Ok(())
}

/// Save a node template to storage and upsert it into the shared registry.
///
/// Single write entry so the HTTP surface never drifts from the runtime.
/// The dry-run validator runs as the final gate: a template that fails it
/// is rejected without touching storage or the registry.
pub async fn save_node_template(
    ctx: &crate::infra::context::ApiContext,
    template: &NodeTemplateStorageMetadata,
) -> crate::ApiResult<crate::infra::dependency::UpdateImpactReport> {
    validate_template_full(template)?;
    let mut template = template.clone();
    // The revision continues from the stored row, never from the incoming
    // document: a snapshot or clone payload carries a stale revision
    // that must not leak into the formal row.
    template.revision = ctx
        .storage
        .node_template
        .load(&template.id)
        .await?
        .map(|row| row.revision + 1)
        .unwrap_or(1);
    template.updated_at = wf_common::monotonic_now();
    ctx.storage.node_template.save(&template).await?;
    ctx.registries
        .upsert_node_template(wf_types::workflow::node_template::NodeTemplate {
            id: template.id.to_string(),
            name: template.name.clone(),
            description: template.description.clone().unwrap_or_default(),
            node_type: template.node_type.clone(),
            default_config: template.default_config.clone(),
            version: template.version.clone(),
        });
    crate::infra::dependency::apply_write_impact(
        ctx,
        crate::definition::draft::DefinitionKind::Node,
        &template.id.to_string(),
        "saved",
    )
    .await
}

/// Replace the stored node template from the transport surface.
///
/// The caller echoes back the `revision` it read; a mismatch is a
/// conflict instead of a silent overwrite. A content-changing replace
/// first preserves the stored template as a snapshot. Internal trusted
/// callers keep using [`save_node_template`] directly.
pub async fn replace_node_template(
    ctx: &crate::infra::context::ApiContext,
    template: &NodeTemplateStorageMetadata,
) -> crate::ApiResult<crate::infra::dependency::UpdateImpactReport> {
    match get_node_template(&ctx.storage, &template.id.to_string()).await {
        Ok(stored) => {
            if stored.revision != template.revision {
                return Err(ApiError::Conflict(format!(
                    "node template '{}' was modified since it was read (expected revision {}, got {}); reload before saving",
                    template.id, stored.revision, template.revision
                )));
            }
            let mut before = stored.clone();
            before.updated_at = 0;
            before.revision = 0;
            let mut after = template.clone();
            after.updated_at = 0;
            after.revision = 0;
            if before != after {
                validate_template_full(template)?;
                crate::definition::draft::preserve_formal_snapshot(
                    ctx,
                    crate::definition::draft::DefinitionKind::Node,
                    &template.id.to_string(),
                    "pre-update",
                )
                .await?;
            }
        }
        Err(ApiError::NotFound { .. }) => {}
        Err(other) => return Err(other),
    }
    save_node_template(ctx, template).await
}

pub async fn get_node_template(
    ctx: &StorageContext,
    id: &str,
) -> crate::ApiResult<NodeTemplateStorageMetadata> {
    ctx.node_template
        .load(id)
        .await?
        .ok_or_else(|| not_found("node_template", id))
}

/// Delete a node template from storage and evict it from the registry.
///
/// Live workflows referencing this template must be updated first: deleting
/// a referenced template would leave a dangling typed reference, so the
/// dependent list is returned as a conflict. Deleting the formal template
/// cascades to its draft and its version snapshots; derived templates are
/// independent instances and are kept.
pub async fn delete_node_template(
    ctx: &crate::infra::context::ApiContext,
    id: &str,
) -> crate::ApiResult<bool> {
    let dependents = crate::infra::dependency::find_dependents(
        ctx,
        crate::infra::dependency::DependencyKind::Node,
        id,
    )
    .await?;
    if !dependents.is_empty() {
        let locations = dependents
            .iter()
            .take(8)
            .map(|d| format!("{} ({})", d.workflow_id, d.field))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ApiError::Conflict(format!(
            "node template '{id}' is still referenced by {} dependents: {locations}",
            dependents.len()
        )));
    }
    let deleted = ctx.storage.node_template.delete(id).await?;
    if deleted {
        ctx.registries.remove_node_template(id);
        let _ = ctx.storage.node_draft.delete(id).await;
        crate::definition::draft::delete_all_formal_snapshots(
            ctx,
            crate::definition::draft::DefinitionKind::Node,
            id,
        )
        .await?;
        let _ = ctx.storage.template_usage.delete(id).await;
        crate::infra::dependency::publish_resource_changed(
            ctx,
            crate::definition::draft::DefinitionKind::Node.as_str(),
            id,
            "deleted",
        )
        .await;
    }
    Ok(deleted)
}

pub async fn list_node_templates(
    ctx: &StorageContext,
    options: Option<NodeTemplateListOptions>,
) -> crate::ApiResult<Vec<NodeTemplateStorageMetadata>> {
    ctx.node_template.list(options).await.map_err(Into::into)
}

pub async fn list_node_templates_by_type(
    ctx: &StorageContext,
    node_type: &str,
) -> crate::ApiResult<Vec<NodeTemplateStorageMetadata>> {
    ctx.node_template
        .list_by_node_type(node_type)
        .await
        .map_err(Into::into)
}

/// Read-only dry-run validation of a node template: the full builder
/// validator runs without persisting anything or touching the registry.
///
/// The compile gate calls this before save; the formal save re-runs the
/// same check as its final gate.
pub fn validate_node_template_dry_run(
    template: &NodeTemplateStorageMetadata,
) -> wf_types::ValidationResult {
    let mut result = wf_types::ValidationResult::default();
    let typed = wf_types::workflow::node_template::NodeTemplate {
        id: template.id.to_string(),
        name: template.name.clone(),
        description: template.description.clone().unwrap_or_default(),
        node_type: template.node_type.clone(),
        default_config: template.default_config.clone(),
        version: template.version.clone(),
    };
    if let Err(e) = wf_config::processor::node_template::validate_node_template(&typed) {
        result.push_error(wf_types::ValidationError::new("template", e.to_string()));
    }
    result
}

/// Digest of a node template.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeTemplateSummary {
    pub id: String,
    pub name: String,
    pub node_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub updated_at: i64,
}

/// Project `list_node_templates` results onto [`NodeTemplateSummary`].
pub async fn node_template_summaries(
    ctx: &StorageContext,
    options: Option<NodeTemplateListOptions>,
) -> crate::ApiResult<Vec<NodeTemplateSummary>> {
    Ok(list_node_templates(ctx, options)
        .await?
        .into_iter()
        .map(|t| NodeTemplateSummary {
            id: t.id.to_string(),
            name: t.name,
            node_type: t.node_type,
            description: t.description,
            updated_at: t.updated_at,
        })
        .collect())
}

/// Browse node templates from storage plus the live registry.
///
/// Stored entries keep their id and own their editable metadata. Registry
/// entries fill in predefined and plugin-contributed templates that were
/// never written to storage, so the add-node drawer sees both sources.
pub async fn node_template_summaries_with_registry(
    ctx: &crate::infra::context::ApiContext,
) -> crate::ApiResult<Vec<NodeTemplateSummary>> {
    let mut summaries = node_template_summaries(&ctx.storage, None).await?;
    let mut seen: HashSet<String> = summaries.iter().map(|summary| summary.id.clone()).collect();
    for id in ctx.registries.node_templates().list() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(template) = ctx.registries.node_templates().get(&id) else {
            continue;
        };
        summaries.push(NodeTemplateSummary {
            id,
            name: template.name.clone(),
            node_type: template.node_type.clone(),
            description: (!template.description.is_empty()).then(|| template.description.clone()),
            updated_at: 0,
        });
    }
    Ok(summaries)
}

/// Export a node template as a JSON string.
pub async fn export_template(ctx: &StorageContext, id: &str) -> crate::ApiResult<String> {
    let template = get_node_template(ctx, id).await?;
    serde_json::to_string_pretty(&template).map_err(Into::into)
}

/// Import a node template from a JSON string and index it; returns the id.
pub async fn import_template(
    ctx: &crate::infra::context::ApiContext,
    json: &str,
) -> crate::ApiResult<String> {
    let template: NodeTemplateStorageMetadata = crate::template::parse_import(json)?;
    save_node_template(ctx, &template).await?;
    Ok(template.id.to_string())
}

/// Clone a node template under a server-generated id and index the clone.
pub async fn clone_template(
    ctx: &crate::infra::context::ApiContext,
    id: &str,
    new_name: &str,
) -> crate::ApiResult<NodeTemplateStorageMetadata> {
    let source = get_node_template(&ctx.storage, id).await?;
    let now = wf_common::now();
    let cloned = NodeTemplateStorageMetadata {
        revision: 0,
        id: format!("cloned-{}", wf_common::generate_id()),
        name: new_name.to_string(),
        node_type: source.node_type,
        description: source.description,
        version: source.version,
        default_config: source.default_config,
        derived_from: Some(wf_types::workflow::definition::DefinitionDerivation::new(
            "node", id, now,
        )),
        created_at: now,
        updated_at: now,
    };
    save_node_template(ctx, &cloned).await?;
    Ok(cloned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_core::registry::{MutableRegistry, Registry};
    use wf_resource::registry::ResourceRegistries;

    fn make_ctx() -> Arc<crate::infra::context::ApiContext> {
        Arc::new(crate::infra::context::ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn make_template(id: &str, node_type: &str) -> NodeTemplateStorageMetadata {
        NodeTemplateStorageMetadata {
            revision: 0,
            id: id.into(),
            name: format!("template {}", id),
            node_type: node_type.into(),
            description: None,
            version: None,
            default_config: None,
            created_at: 1000,
            updated_at: 1000,

            derived_from: None,
        }
    }

    #[tokio::test]
    async fn summaries_include_registry_entries() {
        let ctx = make_ctx();
        ctx.registries
            .node_templates()
            .register(
                "nt-plugin".to_string(),
                Arc::new(wf_types::workflow::node_template::NodeTemplate {
                    id: "nt-plugin".into(),
                    name: "Plugin Step".into(),
                    description: "plugin-owned".into(),
                    node_type: "acme.step".into(),
                    default_config: None,
                    version: None,
                }),
            )
            .expect("registry insert must succeed");

        let summaries = node_template_summaries_with_registry(&ctx).await.unwrap();
        let plugin = summaries.iter().find(|row| row.id == "nt-plugin").unwrap();
        assert_eq!(plugin.name, "Plugin Step");
        assert_eq!(plugin.node_type, "acme.step");
    }

    #[tokio::test]
    async fn node_template_crud() {
        let ctx = make_ctx();
        save_node_template(&ctx, &make_template("nt-1", "llm"))
            .await
            .unwrap();

        let loaded = get_node_template(&ctx.storage, "nt-1").await.unwrap();
        assert_eq!(loaded.node_type, "llm");

        let err = get_node_template(&ctx.storage, "nt-missing")
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::NotFound { .. }));

        assert!(delete_node_template(&ctx, "nt-1").await.unwrap());
        assert!(!delete_node_template(&ctx, "nt-1").await.unwrap());
    }

    /// The formal save assigns revision one to a new row and increments
    /// it on every save; a replace carrying any other revision conflicts
    /// and leaves no preservation snapshot behind.
    #[tokio::test]
    async fn revision_advances_and_gates_replace() {
        let ctx = make_ctx();
        save_node_template(&ctx, &make_template("nt-rev", "llm"))
            .await
            .unwrap();
        let stored = get_node_template(&ctx.storage, "nt-rev").await.unwrap();
        assert_eq!(stored.revision, 1);

        let mut stale = stored.clone();
        stale.name = "stale".into();
        stale.revision = 0;
        let err = replace_node_template(&ctx, &stale).await.unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
        assert!(
            crate::template::node_version::list_node_template_versions(&ctx, "nt-rev")
                .await
                .unwrap()
                .is_empty(),
            "a conflicted replace leaves no snapshot"
        );

        let mut update = stored.clone();
        update.name = "renamed".into();
        replace_node_template(&ctx, &update).await.unwrap();
        let replaced = get_node_template(&ctx.storage, "nt-rev").await.unwrap();
        assert_eq!(replaced.revision, 2);
        assert_eq!(replaced.name, "renamed");
    }

    #[tokio::test]
    async fn node_template_rejects_missing_fields() {
        let ctx = make_ctx();
        let mut unnamed = make_template("nt-bad", "llm");
        unnamed.name = "  ".to_string();
        assert!(save_node_template(&ctx, &unnamed).await.is_err());
        let mut untyped = make_template("nt-bad-2", "llm");
        untyped.node_type = String::new();
        assert!(save_node_template(&ctx, &untyped).await.is_err());
    }

    #[tokio::test]
    async fn node_template_domain_methods() {
        let ctx = make_ctx();
        save_node_template(&ctx, &make_template("nt-1", "llm"))
            .await
            .unwrap();
        save_node_template(&ctx, &make_template("nt-2", "code"))
            .await
            .unwrap();
        save_node_template(&ctx, &make_template("nt-3", "llm"))
            .await
            .unwrap();

        let llm = list_node_templates_by_type(&ctx.storage, "llm")
            .await
            .unwrap();
        assert_eq!(llm.len(), 2);

        let listed = list_node_templates(&ctx.storage, None).await.unwrap();
        assert_eq!(listed.len(), 3);
    }

    #[tokio::test]
    async fn node_template_summaries_export_import_clone() {
        let ctx = make_ctx();
        save_node_template(&ctx, &make_template("nt-1", "llm"))
            .await
            .unwrap();

        let summaries = node_template_summaries(&ctx.storage, None).await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].node_type, "llm");

        let json = export_template(&ctx.storage, "nt-1").await.unwrap();
        let imported_id = import_template(&ctx, &json).await.unwrap();
        assert_eq!(imported_id, "nt-1");
        assert_eq!(
            get_node_template(&ctx.storage, "nt-1")
                .await
                .unwrap()
                .node_type,
            "llm"
        );

        let cloned = clone_template(&ctx, "nt-1", "Clone").await.unwrap();
        assert_ne!(cloned.id.to_string(), "nt-1");
        assert_eq!(cloned.name, "Clone");
        assert!(ctx.registries.node_templates().has(&cloned.id));
    }

    fn workflow_with_node_template(id: &str, template_id: &str) -> wf_types::WorkflowDefinition {
        let now = wf_common::now();
        let edge = |id: &str, source: &str, target: &str| wf_types::workflow::Edge {
            id: id.into(),
            source_node_id: source.into(),
            target_node_id: target.into(),
            r#type: wf_types::workflow::EdgeType::Default,
            condition: None,
            label: None,
            description: None,
            weight: None,
            metadata: None,
            error_route: None,
        };
        wf_types::WorkflowDefinition {
            revision: 0,
            id: id.into(),
            name: format!("Workflow {id}"),
            description: None,
            r#type: None,
            version: None,
            nodes: vec![
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "start".into(),
                    node_type: wf_types::node::StaticNodeType::Start,
                    name: None,
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
                    references: vec![wf_types::node::NodeReference::NodeTemplate {
                        id: template_id.into(),
                        version: None,
                    }],
                    id: "step-1".into(),
                    node_type: wf_types::node::StaticNodeType::Llm,
                    name: None,
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "end".into(),
                    node_type: wf_types::node::StaticNodeType::End,
                    name: None,
                    description: None,
                    config: None,
                    execution_config: None,
                },
            ],
            edges: vec![edge("e1", "start", "step-1"), edge("e2", "step-1", "end")],
            config: None,
            variables: None,
            input_strict: None,
            triggered_subworkflow_config: None,
            metadata: None,
            available_tools: None,
            hooks: None,
            layout: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn node_template_reports_dependents_and_blocks_delete() {
        let ctx = make_ctx();
        save_node_template(&ctx, &make_template("nt-dep", "llm"))
            .await
            .unwrap();
        ctx.storage
            .workflow
            .save(&workflow_with_node_template("wf-dep", "nt-dep"))
            .await
            .unwrap();

        let report = save_node_template(&ctx, &make_template("nt-dep", "llm"))
            .await
            .unwrap();
        assert!(report
            .dependents
            .iter()
            .any(|d| d.workflow_id == "wf-dep" && d.node_id == "step-1"));

        let err = delete_node_template(&ctx, "nt-dep").await.unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
    }
}
