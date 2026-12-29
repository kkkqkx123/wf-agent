//! Trigger template version management: manual release snapshots,
//! single version reads and listings. Automatic preservation of a prior
//! formal state lives in the shared definition lifecycle, not here.

use wf_storage::adapter::trigger_template::TriggerTemplateStorageAdapter;

use crate::infra::context::ApiContext;

/// Save a manual release snapshot of a trigger template.
///
/// The label must be a strict business version equal to the template's
/// own version, and the template must pass the formal-save gate.
/// Snapshots are immutable, so an existing label is a conflict.
pub async fn save_trigger_template_version(
    ctx: &ApiContext,
    trigger_id: &str,
    version: &str,
    template: &wf_types::TriggerTemplateStorageMetadata,
) -> crate::ApiResult<()> {
    wf_types::version::parse_business_version(version).map_err(crate::ApiError::Validation)?;
    if template.version.as_deref() != Some(version) {
        return Err(crate::ApiError::Validation(format!(
            "version label '{version}' must equal the trigger template version '{}'",
            template.version.as_deref().unwrap_or("<none>")
        )));
    }
    crate::trigger::template::validate_formal_save(ctx, template).await?;
    ctx.storage
        .trigger_template
        .save_version(trigger_id, version, template)
        .await?;
    Ok(())
}

pub async fn get_trigger_template_version(
    ctx: &ApiContext,
    trigger_id: &str,
    version: &str,
) -> crate::ApiResult<wf_types::TriggerTemplateStorageMetadata> {
    ctx.storage
        .trigger_template
        .load_version(trigger_id, version)
        .await?
        .ok_or_else(|| {
            crate::not_found(
                "trigger_template_version",
                &format!("{}:v{}", trigger_id, version),
            )
        })
}

pub async fn list_trigger_template_versions(
    ctx: &ApiContext,
    trigger_id: &str,
) -> crate::ApiResult<Vec<wf_types::VersionSummary>> {
    ctx.storage
        .trigger_template
        .list_versions(trigger_id)
        .await
        .map_err(Into::into)
}

/// Roll back a trigger template to a saved version.
pub async fn rollback_trigger_template(
    ctx: &ApiContext,
    trigger_id: &str,
    version: &str,
) -> crate::ApiResult<()> {
    let template = get_trigger_template_version(ctx, trigger_id, version).await?;
    let fallback = format!("pre-rollback-{version}");
    crate::definition::draft::preserve_formal_snapshot(
        ctx,
        crate::definition::draft::DefinitionKind::Trigger,
        trigger_id,
        &fallback,
    )
    .await?;

    crate::trigger::template::save(ctx, &template).await?;
    Ok(())
}

/// Delete one version snapshot; the formal template is untouched.
pub async fn delete_trigger_template_version(
    ctx: &ApiContext,
    trigger_id: &str,
    version: &str,
) -> crate::ApiResult<bool> {
    get_trigger_template_version(ctx, trigger_id, version).await?;
    ctx.storage
        .trigger_template
        .delete_version(trigger_id, version)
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

    fn template(id: &str) -> wf_types::TriggerTemplateStorageMetadata {
        wf_types::TriggerTemplateStorageMetadata {
            id: id.into(),
            name: format!("template-{id}"),
            trigger_type: "event".into(),
            description: None,
            version: Some("1.0.0".into()),
            category: None,
            tags: None,
            enabled: true,
            max_triggers: None,
            priority: None,
            dispatch_mode: None,
            condition: None,
            action_config: None,
            derived_from: None,
            created_at: wf_common::now(),
            updated_at: wf_common::now(),
        }
    }

    #[tokio::test]
    async fn trigger_template_version_round_trip_and_rollback() {
        let ctx = make_ctx();
        crate::trigger::template::save(&ctx, &template("tt-v"))
            .await
            .unwrap();
        save_trigger_template_version(&ctx, "tt-v", "1.0.0", &template("tt-v"))
            .await
            .unwrap();

        let mut renamed = template("tt-v");
        renamed.name = "renamed".into();
        crate::trigger::template::save(&ctx, &renamed)
            .await
            .unwrap();

        rollback_trigger_template(&ctx, "tt-v", "1.0.0")
            .await
            .unwrap();
        let restored = crate::trigger::template::get(&ctx, "tt-v").await.unwrap();
        assert_eq!(restored.name, "template-tt-v");

        let versions = list_trigger_template_versions(&ctx, "tt-v").await.unwrap();
        assert!(
            versions.len() >= 2,
            "rollback must preserve the pre-rollback current as a version"
        );
    }
}
