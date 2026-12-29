use wf_storage::adapter::agent::AgentStorageAdapter;

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiResult};

use super::*;

pub async fn list_agent_template_versions(
    ctx: &ApiContext,
    id: &str,
) -> ApiResult<Vec<wf_types::VersionSummary>> {
    // Versions are stored rows: storage existence alone allows the read so
    // a missing registry view cannot hide saved versions.
    let formal = load_definition(ctx, id).await?;
    let mut summaries = ctx
        .storage
        .agent
        .list_versions(id)
        .await
        .map_err(crate::ApiError::from)?;
    crate::definition::draft::mark_current(&mut summaries, formal.version.as_deref());
    Ok(summaries)
}

pub async fn get_agent_template_version(
    ctx: &ApiContext,
    id: &str,
    version: &str,
) -> ApiResult<wf_types::agent::AgentDefinition> {
    ctx.storage
        .agent
        .load_version(id, version)
        .await
        .map_err(crate::ApiError::from)?
        .ok_or_else(|| not_found("agent_template_version", &format!("{}:v{}", id, version)))
}

pub async fn save_agent_template_version(
    ctx: &ApiContext,
    id: &str,
    version: &str,
    definition: &wf_types::agent::AgentDefinition,
) -> ApiResult<()> {
    wf_types::version::parse_business_version(version).map_err(crate::ApiError::Validation)?;
    if definition.version.as_deref() != Some(version) {
        return Err(crate::ApiError::Validation(format!(
            "version label '{version}' must equal the agent version '{}'",
            definition.version.as_deref().unwrap_or("<none>")
        )));
    }
    super::agent_templates::validate_definition(ctx, definition).await?;
    ctx.storage
        .agent
        .save_version(
            id,
            version,
            wf_types::SnapshotKind::Release,
            "manual",
            definition,
        )
        .await
        .map_err(crate::ApiError::from)?;
    crate::definition::draft::opportunistic_prune(
        ctx,
        crate::definition::draft::DefinitionKind::Agent,
        id,
    )
    .await;
    Ok(())
}

pub async fn rollback_agent_template(ctx: &ApiContext, id: &str, version: &str) -> ApiResult<()> {
    let definition = get_agent_template_version(ctx, id, version).await?;
    super::agent_templates::validate_definition(ctx, &definition).await?;
    let fallback = format!("pre-rollback-{version}");
    crate::definition::draft::preserve_formal_snapshot(
        ctx,
        crate::definition::draft::DefinitionKind::Agent,
        id,
        &fallback,
    )
    .await?;
    update_agent_definition(ctx, &definition).await?;
    Ok(())
}

/// Delete one version snapshot; the formal definition is untouched.
pub async fn delete_agent_template_version(
    ctx: &ApiContext,
    id: &str,
    version: &str,
) -> ApiResult<bool> {
    get_agent_template_version(ctx, id, version).await?;
    if crate::definition::draft::version_pin_in_use(
        ctx,
        crate::definition::draft::DefinitionKind::Agent,
        id,
        version,
    )
    .await?
    {
        return Err(crate::ApiError::Conflict(format!(
            "agent template version '{version}' is still pinned"
        )));
    }
    ctx.storage
        .agent
        .delete_version(id, version)
        .await
        .map_err(crate::ApiError::from)?;
    Ok(true)
}

/// Apply a versioned update to an agent definition: optionally preserve
/// the current stored definition, resolve the new release label, and
/// save the updated definition under it. An updated definition whose
/// version differs from the current one names the label explicitly; an
/// unchanged or absent version generates the label from the strategy.
pub async fn create_agent_template_versioned_update(
    ctx: &ApiContext,
    id: &str,
    strategy: wf_types::VersionStrategy,
    updated: &wf_types::agent::AgentDefinition,
    keep_original: bool,
) -> ApiResult<String> {
    let current = load_definition(ctx, id).await?;
    super::agent_templates::validate_definition(ctx, updated).await?;
    if keep_original {
        crate::definition::draft::preserve_formal_snapshot(
            ctx,
            crate::definition::draft::DefinitionKind::Agent,
            id,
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
        crate::definition::draft::DefinitionKind::Agent,
        id,
        current.version.as_deref(),
        explicit,
        strategy,
    )
    .await?;
    let mut updated = updated.clone();
    updated.id = current.id.clone();
    updated.version = Some(label.clone());
    update_agent_definition(ctx, &updated).await?;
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

    fn definition(id: &str, version: &str) -> wf_types::agent::AgentDefinition {
        wf_types::agent::AgentDefinition {
            revision: 0,
            id: id.into(),
            name: format!("Agent {id}"),
            description: None,
            version: Some(version.into()),
            config: None,
            metadata: None,
            created_at: wf_common::now(),
            updated_at: wf_common::now(),
        }
    }

    #[tokio::test]
    async fn agent_versioned_update_generates_label() {
        let ctx = make_ctx();
        let stored = definition("agent-v", "1.0.0");
        crate::agent::save_agent_template(&ctx, &stored)
            .await
            .unwrap();
        save_agent_template_version(&ctx, "agent-v", "1.0.0", &stored)
            .await
            .unwrap();

        let mut updated = definition("agent-v", "1.0.0");
        updated.name = "Renamed".into();
        let label = create_agent_template_versioned_update(
            &ctx,
            "agent-v",
            wf_types::VersionStrategy::Patch,
            &updated,
            false,
        )
        .await
        .unwrap();
        assert_eq!(label, "1.0.1");
        let current = load_definition(&ctx, "agent-v").await.unwrap();
        assert_eq!(current.version.as_deref(), Some("1.0.1"));
        let summaries = list_agent_template_versions(&ctx, "agent-v").await.unwrap();
        assert!(summaries.iter().any(|v| v.label == "1.0.0"
            && v.snapshot_kind == wf_types::SnapshotKind::Release
            && !v.is_current));
    }
}
