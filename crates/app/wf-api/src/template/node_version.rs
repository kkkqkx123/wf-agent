//! Node template version management: manual release snapshots, single
//! version reads and listings. Automatic preservation of a prior formal
//! state lives in the shared definition lifecycle, not here.

use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::node_template::NodeTemplateStorageAdapter;

use crate::ApiContext;

/// Save a manual release snapshot of a node template.
///
/// The label must be a strict business version equal to the template's
/// own version, and the template must pass the formal-save gate.
/// Snapshots are immutable, so an existing label is a conflict.
pub async fn save_node_template_version(
    ctx: &ApiContext,
    node_id: &str,
    version: &str,
    template: &wf_types::NodeTemplateStorageMetadata,
) -> crate::ApiResult<()> {
    wf_types::version::parse_business_version(version).map_err(crate::ApiError::Validation)?;
    if template.version.as_deref() != Some(version) {
        return Err(crate::ApiError::Validation(format!(
            "version label '{version}' must equal the node template version '{}'",
            template.version.as_deref().unwrap_or("<none>")
        )));
    }
    crate::template::node_template::validate_template_full(template)?;
    ctx.storage
        .node_template
        .save_version(
            node_id,
            version,
            wf_types::SnapshotKind::Release,
            "manual",
            template,
        )
        .await?;
    crate::definition::draft::opportunistic_prune(
        ctx,
        crate::definition::draft::DefinitionKind::Node,
        node_id,
    )
    .await;
    Ok(())
}

pub async fn get_node_template_version(
    ctx: &ApiContext,
    node_id: &str,
    version: &str,
) -> crate::ApiResult<wf_types::NodeTemplateStorageMetadata> {
    ctx.storage
        .node_template
        .load_version(node_id, version)
        .await?
        .ok_or_else(|| {
            crate::not_found(
                "node_template_version",
                &format!("{}:v{}", node_id, version),
            )
        })
}

pub async fn list_node_template_versions(
    ctx: &ApiContext,
    node_id: &str,
) -> crate::ApiResult<Vec<wf_types::VersionSummary>> {
    let mut summaries = ctx
        .storage
        .node_template
        .list_versions(node_id)
        .await
        .map_err(crate::ApiError::from)?;
    let formal_version = ctx
        .storage
        .node_template
        .load(node_id)
        .await?
        .and_then(|template| template.version);
    crate::definition::draft::mark_current(&mut summaries, formal_version.as_deref());
    Ok(summaries)
}

/// Roll back a node template to a saved version.
pub async fn rollback_node_template(
    ctx: &ApiContext,
    node_id: &str,
    version: &str,
) -> crate::ApiResult<()> {
    let template = get_node_template_version(ctx, node_id, version).await?;
    crate::template::node_template::validate_template_full(&template)?;
    let fallback = format!("pre-rollback-{version}");
    crate::definition::draft::preserve_formal_snapshot(
        ctx,
        crate::definition::draft::DefinitionKind::Node,
        node_id,
        &fallback,
    )
    .await?;

    crate::template::node_template::save_node_template(ctx, &template).await?;
    Ok(())
}

/// Delete one version snapshot; the formal template is untouched.
pub async fn delete_node_template_version(
    ctx: &ApiContext,
    node_id: &str,
    version: &str,
) -> crate::ApiResult<bool> {
    // Loading first keeps the error contract identical to the other
    // version reads: unknown versions are `NotFound`, not silent success.
    get_node_template_version(ctx, node_id, version).await?;
    if crate::definition::draft::version_pin_in_use(
        ctx,
        crate::definition::draft::DefinitionKind::Node,
        node_id,
        version,
    )
    .await?
    {
        return Err(crate::ApiError::Conflict(format!(
            "node template version '{version}' is still pinned by a workflow node"
        )));
    }
    ctx.storage
        .node_template
        .delete_version(node_id, version)
        .await?;
    Ok(true)
}

/// Apply a versioned update to a node template: optionally preserve the
/// current formal template, resolve the new release label, and save the
/// updated template under it. An updated definition whose version differs
/// from the current one names the label explicitly; an unchanged or
/// absent version generates the label from the strategy.
pub async fn create_node_template_versioned_update(
    ctx: &ApiContext,
    node_id: &str,
    strategy: wf_types::VersionStrategy,
    updated: &wf_types::NodeTemplateStorageMetadata,
    keep_original: bool,
) -> crate::ApiResult<String> {
    let current = crate::template::node_template::get_node_template(&ctx.storage, node_id).await?;
    crate::template::node_template::validate_template_full(updated)?;
    if keep_original {
        crate::definition::draft::preserve_formal_snapshot(
            ctx,
            crate::definition::draft::DefinitionKind::Node,
            node_id,
            "pre-update",
        )
        .await?;
    }
    let explicit = updated
        .version
        .as_deref()
        .filter(|version| current.version.as_deref() != Some(version));
    let label = crate::definition::draft::resolve_release_label(
        ctx,
        crate::definition::draft::DefinitionKind::Node,
        node_id,
        current.version.as_deref(),
        explicit,
        strategy,
    )
    .await?;
    let mut updated = updated.clone();
    updated.id = current.id.clone();
    updated.version = Some(label.clone());
    crate::template::node_template::save_node_template(ctx, &updated).await?;
    Ok(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn template(id: &str) -> wf_types::NodeTemplateStorageMetadata {
        wf_types::NodeTemplateStorageMetadata {
            revision: 0,
            id: id.into(),
            name: format!("template {id}"),
            node_type: "llm".into(),
            description: None,
            version: Some("1.0.0".into()),
            default_config: None,
            derived_from: None,
            created_at: wf_common::now(),
            updated_at: wf_common::now(),
        }
    }

    #[tokio::test]
    async fn node_template_version_round_trip_and_rollback() {
        let ctx = make_ctx();
        crate::template::node_template::save_node_template(&ctx, &template("nt-v"))
            .await
            .unwrap();
        save_node_template_version(&ctx, "nt-v", "1.0.0", &template("nt-v"))
            .await
            .unwrap();

        let mut renamed = template("nt-v");
        renamed.name = "renamed".into();
        crate::template::node_template::save_node_template(&ctx, &renamed)
            .await
            .unwrap();

        rollback_node_template(&ctx, "nt-v", "1.0.0").await.unwrap();
        let restored = crate::template::node_template::get_node_template(&ctx.storage, "nt-v")
            .await
            .unwrap();
        assert_eq!(restored.name, "template nt-v");

        let versions = list_node_template_versions(&ctx, "nt-v").await.unwrap();
        assert!(
            versions.len() >= 2,
            "rollback must preserve the pre-rollback current as a version"
        );
    }

    #[tokio::test]
    async fn node_template_versioned_update_generates_skips_and_conflicts() {
        let ctx = make_ctx();
        crate::template::node_template::save_node_template(&ctx, &template("nt-v"))
            .await
            .unwrap();

        let mut updated = template("nt-v");
        updated.name = "renamed".into();
        let label = create_node_template_versioned_update(
            &ctx,
            "nt-v",
            wf_types::VersionStrategy::Patch,
            &updated,
            true,
        )
        .await
        .unwrap();
        assert_eq!(label, "1.0.1");
        let versions = list_node_template_versions(&ctx, "nt-v").await.unwrap();
        assert!(versions
            .iter()
            .any(|v| v.label == "1.0.0" && v.snapshot_kind == wf_types::SnapshotKind::Automatic));
        assert!(versions.iter().any(|v| v.is_current == false));

        let mut explicit = template("nt-v");
        explicit.version = Some("1.0.0".into());
        let err = create_node_template_versioned_update(
            &ctx,
            "nt-v",
            wf_types::VersionStrategy::Patch,
            &explicit,
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
    }

    #[tokio::test]
    async fn pinned_node_template_version_cannot_be_deleted() {
        let ctx = make_ctx();
        crate::template::node_template::save_node_template(&ctx, &template("nt-v"))
            .await
            .unwrap();
        save_node_template_version(&ctx, "nt-v", "1.0.0", &template("nt-v"))
            .await
            .unwrap();
        let workflow = wf_types::WorkflowDefinition {
            revision: 0,
            id: "wf-pin".into(),
            name: "pin".into(),
            description: None,
            r#type: None,
            version: None,
            nodes: vec![wf_types::node::BaseStaticNode {
                id: "n1".into(),
                node_type: wf_types::node::StaticNodeType::Llm,
                name: None,
                description: None,
                config: None,
                references: vec![wf_types::node::NodeReference::NodeTemplate {
                    id: "nt-v".into(),
                    version: Some("1.0.0".into()),
                }],
                execution_config: None,
            }],
            edges: vec![],
            config: None,
            variables: None,
            input_strict: None,
            triggered_subworkflow_config: None,
            metadata: None,
            available_tools: None,
            hooks: None,
            layout: None,
            created_at: wf_common::now(),
            updated_at: wf_common::now(),
        };
        ctx.storage.workflow.save(&workflow).await.unwrap();

        let err = delete_node_template_version(&ctx, "nt-v", "1.0.0")
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
        assert!(get_node_template_version(&ctx, "nt-v", "1.0.0")
            .await
            .is_ok());
    }
}
