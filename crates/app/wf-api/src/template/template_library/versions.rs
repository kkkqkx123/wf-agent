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
    load_definition(ctx, id).await?;
    ctx.storage
        .agent
        .list_versions(id)
        .await
        .map_err(crate::ApiError::from)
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
        .save_version(id, version, definition)
        .await
        .map_err(crate::ApiError::from)
}

pub async fn rollback_agent_template(ctx: &ApiContext, id: &str, version: &str) -> ApiResult<()> {
    let definition = get_agent_template_version(ctx, id, version).await?;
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
    ctx.storage
        .agent
        .delete_version(id, version)
        .await
        .map_err(crate::ApiError::from)?;
    Ok(true)
}
