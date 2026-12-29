//! Node template version management: manual release snapshots, single
//! version reads and listings. Automatic preservation of a prior formal
//! state lives in the shared definition lifecycle, not here.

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
        .save_version(node_id, version, template)
        .await?;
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
    ctx.storage
        .node_template
        .list_versions(node_id)
        .await
        .map_err(Into::into)
}

/// Roll back a node template to a saved version.
pub async fn rollback_node_template(
    ctx: &ApiContext,
    node_id: &str,
    version: &str,
) -> crate::ApiResult<()> {
    let template = get_node_template_version(ctx, node_id, version).await?;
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
    ctx.storage
        .node_template
        .delete_version(node_id, version)
        .await?;
    Ok(true)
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
}
