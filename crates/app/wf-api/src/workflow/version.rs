//! Workflow version management: manual release snapshots, single-version
//! reads and listings. Automatic preservation of a prior formal state
//! during rollback, promotion and replacement lives in the shared
//! definition lifecycle, not here.

use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::workflow::WorkflowStorageAdapter;

use crate::ApiContext;
use wf_types::WorkflowDefinition;

/// Save a manual release snapshot of a workflow definition.
///
/// The label is the snapshot identity: it must be a strict business
/// version equal to the definition's own version. Snapshots are
/// immutable, so saving under an existing label is a conflict.
pub async fn save_workflow_version(
    ctx: &ApiContext,
    workflow_id: &str,
    version: &str,
    template: &WorkflowDefinition,
) -> crate::ApiResult<()> {
    wf_types::version::parse_business_version(version).map_err(crate::ApiError::Validation)?;
    if template.version.as_deref() != Some(version) {
        return Err(crate::ApiError::Validation(format!(
            "version label '{version}' must equal the workflow version '{}'",
            template.version.as_deref().unwrap_or("<none>")
        )));
    }
    crate::workflow::validation::validate_workflow(template)?;
    ctx.storage
        .workflow
        .save_version(
            workflow_id,
            version,
            wf_types::SnapshotKind::Release,
            "manual",
            template,
        )
        .await?;
    crate::definition::draft::opportunistic_prune(
        ctx,
        crate::definition::draft::DefinitionKind::Workflow,
        workflow_id,
    )
    .await;
    Ok(())
}

pub async fn get_workflow_version(
    ctx: &ApiContext,
    workflow_id: &str,
    version: &str,
) -> crate::ApiResult<WorkflowDefinition> {
    ctx.storage
        .workflow
        .load_version(workflow_id, version)
        .await?
        .ok_or_else(|| {
            crate::not_found("workflow_version", &format!("{}:v{}", workflow_id, version))
        })
}

pub async fn list_workflow_versions(
    ctx: &ApiContext,
    workflow_id: &str,
) -> crate::ApiResult<Vec<wf_types::VersionSummary>> {
    let mut summaries = ctx
        .storage
        .workflow
        .list_versions(workflow_id)
        .await
        .map_err(crate::ApiError::from)?;
    let formal_version = ctx
        .storage
        .workflow
        .load(workflow_id)
        .await?
        .and_then(|definition| definition.version);
    crate::definition::draft::mark_current(&mut summaries, formal_version.as_deref());
    Ok(summaries)
}

/// Delete one snapshot; the formal definition is untouched.
pub async fn delete_workflow_version(
    ctx: &ApiContext,
    workflow_id: &str,
    version: &str,
) -> crate::ApiResult<bool> {
    get_workflow_version(ctx, workflow_id, version).await?;
    if crate::definition::draft::version_pin_in_use(
        ctx,
        crate::definition::draft::DefinitionKind::Workflow,
        workflow_id,
        version,
    )
    .await?
    {
        return Err(crate::ApiError::Conflict(format!(
            "workflow version '{version}' is still pinned by a workflow reference or execution"
        )));
    }
    ctx.storage
        .workflow
        .delete_version(workflow_id, version)
        .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> ApiContext {
        ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        )
    }

    fn make_workflow(version: Option<&str>) -> WorkflowDefinition {
        WorkflowDefinition {
            revision: 0,
            id: "wf-v".into(),
            name: "Workflow wf-v".into(),
            description: None,
            r#type: None,
            version: version.map(str::to_string),
            nodes: vec![
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "start".into(),
                    node_type: wf_types::node::StaticNodeType::Start,
                    name: Some("start".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "end".into(),
                    node_type: wf_types::node::StaticNodeType::End,
                    name: Some("end".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
            ],
            edges: vec![wf_types::workflow::Edge {
                id: "e1".into(),
                source_node_id: "start".into(),
                target_node_id: "end".into(),
                r#type: wf_types::workflow::EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            }],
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
        }
    }

    #[tokio::test]
    async fn manual_snapshot_label_must_match_definition_version() {
        let ctx = make_ctx();
        let err = save_workflow_version(&ctx, "wf-v", "1.0.0", &make_workflow(Some("2.0.0")))
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::Validation(_)), "{err:?}");

        let err = save_workflow_version(&ctx, "wf-v", "not-a-version", &make_workflow(None))
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::Validation(_)), "{err:?}");
    }

    #[tokio::test]
    async fn duplicate_snapshot_label_is_a_conflict_not_an_overwrite() {
        let ctx = make_ctx();
        save_workflow_version(&ctx, "wf-v", "1.0.0", &make_workflow(Some("1.0.0")))
            .await
            .unwrap();
        let mut changed = make_workflow(Some("1.0.0"));
        changed.name = "Changed after snapshot".into();
        let err = save_workflow_version(&ctx, "wf-v", "1.0.0", &changed)
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
        let saved = get_workflow_version(&ctx, "wf-v", "1.0.0").await.unwrap();
        assert_eq!(saved.name, "Workflow wf-v");
    }
}
