//! Trigger template version management: manual release snapshots,
//! single version reads and listings. Automatic preservation of a prior
//! formal state lives in the shared definition lifecycle, not here.

use wf_storage::adapter::base::BaseStorageAdapter;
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
        .save_version(
            trigger_id,
            version,
            wf_types::SnapshotKind::Release,
            "manual",
            template,
        )
        .await?;
    crate::definition::draft::opportunistic_prune(
        ctx,
        crate::definition::draft::DefinitionKind::Trigger,
        trigger_id,
    )
    .await;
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
    let mut summaries = ctx
        .storage
        .trigger_template
        .list_versions(trigger_id)
        .await
        .map_err(crate::ApiError::from)?;
    let formal_version = ctx
        .storage
        .trigger_template
        .load(trigger_id)
        .await?
        .and_then(|template| template.version);
    crate::definition::draft::mark_current(&mut summaries, formal_version.as_deref());
    Ok(summaries)
}

/// Roll back a trigger template to a saved version.
pub async fn rollback_trigger_template(
    ctx: &ApiContext,
    trigger_id: &str,
    version: &str,
) -> crate::ApiResult<()> {
    let template = get_trigger_template_version(ctx, trigger_id, version).await?;
    crate::trigger::template::validate_formal_save(ctx, &template).await?;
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
    if crate::definition::draft::version_pin_in_use(
        ctx,
        crate::definition::draft::DefinitionKind::Trigger,
        trigger_id,
        version,
    )
    .await?
    {
        return Err(crate::ApiError::Conflict(format!(
            "trigger template version '{version}' is still pinned"
        )));
    }
    ctx.storage
        .trigger_template
        .delete_version(trigger_id, version)
        .await?;
    Ok(true)
}

/// Apply a versioned update to a trigger template: optionally preserve
/// the current formal template, resolve the new release label, and save
/// the updated template under it. An updated definition whose version
/// differs from the current one names the label explicitly; an unchanged
/// or absent version generates the label from the strategy.
pub async fn create_trigger_template_versioned_update(
    ctx: &ApiContext,
    trigger_id: &str,
    strategy: wf_types::VersionStrategy,
    updated: &wf_types::TriggerTemplateStorageMetadata,
    keep_original: bool,
) -> crate::ApiResult<String> {
    let current = crate::trigger::template::get(ctx, trigger_id).await?;
    crate::trigger::template::validate_formal_save(ctx, updated).await?;
    if keep_original {
        crate::definition::draft::preserve_formal_snapshot(
            ctx,
            crate::definition::draft::DefinitionKind::Trigger,
            trigger_id,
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
        crate::definition::draft::DefinitionKind::Trigger,
        trigger_id,
        current.version.as_deref(),
        explicit,
        strategy,
    )
    .await?;
    let mut updated = updated.clone();
    updated.id = current.id.clone();
    updated.version = Some(label.clone());
    crate::trigger::template::save(ctx, &updated).await?;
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

    fn template(id: &str) -> wf_types::TriggerTemplateStorageMetadata {
        wf_types::TriggerTemplateStorageMetadata {
            revision: 0,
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

    #[tokio::test]
    async fn trigger_template_versioned_update_generates_and_preserves() {
        let ctx = make_ctx();
        crate::trigger::template::save(&ctx, &template("tt-v"))
            .await
            .unwrap();

        let mut updated = template("tt-v");
        updated.name = "renamed".into();
        let label = create_trigger_template_versioned_update(
            &ctx,
            "tt-v",
            wf_types::VersionStrategy::Minor,
            &updated,
            true,
        )
        .await
        .unwrap();
        assert_eq!(label, "1.1.0");
        let current = crate::trigger::template::get(&ctx, "tt-v").await.unwrap();
        assert_eq!(current.version.as_deref(), Some("1.1.0"));
        let versions = list_trigger_template_versions(&ctx, "tt-v").await.unwrap();
        assert!(versions
            .iter()
            .any(|v| v.label == "1.0.0" && v.is_current == false));
    }
}
