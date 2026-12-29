//! Business versioning for workflow definitions. The version field is a
//! strict MAJOR.MINOR.PATCH label used only as a business tag; it never
//! affects checkpoint format or storage schema versions.

use wf_types::workflow::WorkflowMetadata;

use crate::ApiContext;

pub use wf_types::version::VersionStrategy;

/// Field-level changes applied by versioned update.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct WorkflowChanges {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub metadata: Option<WorkflowMetadata>,
    pub nodes: Option<Vec<wf_types::node::BaseStaticNode>>,
    pub edges: Option<Vec<wf_types::workflow::Edge>>,
    pub version: Option<String>,
}

/// Parse a strict MAJOR.MINOR.PATCH business version into the API error
/// surface. Anything else is rejected instead of coerced so malformed
/// input can never slip through.
pub fn parse_business_version(version: &str) -> crate::ApiResult<(u32, u32, u32)> {
    wf_types::version::parse_business_version(version).map_err(crate::ApiError::Validation)
}

/// Create a versioned update of a workflow. Returns the new version.
pub async fn create_versioned_update(
    ctx: &ApiContext,
    workflow_id: &str,
    strategy: VersionStrategy,
    changes: &WorkflowChanges,
    keep_original: bool,
) -> crate::ApiResult<String> {
    let current = super::definition::get_workflow(ctx, workflow_id).await?;

    if keep_original {
        crate::definition::draft::preserve_formal_snapshot(
            ctx,
            crate::definition::draft::DefinitionKind::Workflow,
            workflow_id,
            "pre-update",
        )
        .await?;
    }

    let mut updated = current.clone();
    if let Some(name) = &changes.name {
        updated.name = name.clone();
    }
    if let Some(description) = &changes.description {
        updated.description = description.clone();
    }
    if let Some(metadata) = &changes.metadata {
        updated.metadata = Some(metadata.clone());
    }
    if let Some(nodes) = &changes.nodes {
        updated.nodes = nodes.clone();
    }
    if let Some(edges) = &changes.edges {
        updated.edges = edges.clone();
    }
    let (mut new_version, explicit) = match &changes.version {
        Some(version) => {
            parse_business_version(version)?;
            (version.clone(), true)
        }
        None => (
            wf_types::version::auto_increment_version(
                current.version.as_deref().unwrap_or("0.0.0"),
                strategy,
            )
            .map_err(crate::ApiError::Validation)?,
            false,
        ),
    };
    // A release label already taken by a snapshot must not be reused for
    // different content: an explicit label is a conflict, while a
    // generated label keeps stepping until it reaches a free one.
    loop {
        match super::version::get_workflow_version(ctx, workflow_id, &new_version).await {
            Ok(_) => {
                if explicit {
                    return Err(crate::ApiError::Conflict(format!(
                        "workflow version '{new_version}' already has a saved snapshot"
                    )));
                }
                new_version =
                    wf_types::version::auto_increment_version(&new_version, VersionStrategy::Patch)
                        .map_err(crate::ApiError::Validation)?;
            }
            Err(crate::ApiError::NotFound { .. }) => break,
            Err(other) => return Err(other),
        }
    }
    updated.version = Some(new_version.clone());
    updated.updated_at = wf_common::now();

    super::definition::save_workflow(ctx, &updated).await?;
    Ok(new_version)
}

/// Auto-increment a strict semver string.
pub fn auto_increment_version(
    current_version: &str,
    strategy: VersionStrategy,
) -> crate::ApiResult<String> {
    wf_types::version::auto_increment_version(current_version, strategy)
        .map_err(crate::ApiError::Validation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::definition::{get_workflow, save_workflow};
    use crate::workflow::version::{get_workflow_version as gv, list_workflow_versions};
    use std::sync::Arc;
    use wf_common;
    use wf_core::registry::Registry;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::WorkflowDefinition;

    fn make_ctx() -> ApiContext {
        let storage = StorageContext::new_memory();
        let registries = Arc::new(ResourceRegistries::new());
        ApiContext::new(storage, registries)
    }

    fn make_workflow(id: &str) -> WorkflowDefinition {
        WorkflowDefinition {
            id: id.into(),
            name: format!("Workflow {}", id),
            description: None,
            r#type: None,
            version: Some("1.0.0".into()),
            nodes: vec![
                wf_types::node::BaseStaticNode {
                    id: "start".into(),
                    node_type: wf_types::node::StaticNodeType::Start,
                    name: Some("start".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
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
    async fn test_auto_increment_version() {
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Patch).unwrap(),
            "1.2.4"
        );
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Minor).unwrap(),
            "1.3.0"
        );
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Major).unwrap(),
            "2.0.0"
        );
        assert!(auto_increment_version("", VersionStrategy::Patch).is_err());
        assert!(auto_increment_version("v2", VersionStrategy::Minor).is_err());
        assert!(auto_increment_version("1.2", VersionStrategy::Patch).is_err());
    }

    #[tokio::test]
    async fn test_explicit_invalid_version_is_rejected() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("wf-ver-bad"))
            .await
            .unwrap();
        let err = create_versioned_update(
            &ctx,
            "wf-ver-bad",
            VersionStrategy::Patch,
            &WorkflowChanges {
                version: Some("not-a-version".into()),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, crate::ApiError::Validation(_)));
    }

    #[tokio::test]
    async fn test_create_versioned_update_preserves_original() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("wf-ver")).await.unwrap();

        let new_version = create_versioned_update(
            &ctx,
            "wf-ver",
            VersionStrategy::Minor,
            &WorkflowChanges {
                name: Some("Renamed".into()),
                description: Some(Some("new description".into())),
                ..Default::default()
            },
            true,
        )
        .await
        .unwrap();
        assert_eq!(new_version, "1.1.0");

        let updated = get_workflow(&ctx, "wf-ver").await.unwrap();
        assert_eq!(updated.name, "Renamed");
        assert_eq!(updated.version.as_deref(), Some("1.1.0"));
        assert_eq!(
            ctx.registries.workflows.get("wf-ver").unwrap().name,
            "Renamed"
        );

        let original = gv(&ctx, "wf-ver", "1.0.0")
            .await
            .expect("original preserved as version");
        assert_eq!(original.name, "Workflow wf-ver");
    }

    #[tokio::test]
    async fn test_create_versioned_update_without_keeping_original() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("wf-ver2"))
            .await
            .unwrap();

        let new_version = create_versioned_update(
            &ctx,
            "wf-ver2",
            VersionStrategy::Major,
            &WorkflowChanges {
                version: Some("9.9.9".into()),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
        assert_eq!(new_version, "9.9.9");

        assert!(list_workflow_versions(&ctx, "wf-ver2")
            .await
            .unwrap()
            .is_empty());

        let err = create_versioned_update(
            &ctx,
            "wf-missing",
            VersionStrategy::Patch,
            &WorkflowChanges::default(),
            true,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, crate::ApiError::NotFound { .. }));
    }

    #[tokio::test]
    async fn generated_version_skips_taken_snapshot_labels() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("wf-ver-skip"))
            .await
            .unwrap();
        let mut taken = make_workflow("wf-ver-skip");
        taken.version = Some("1.0.1".into());
        crate::workflow::version::save_workflow_version(&ctx, "wf-ver-skip", "1.0.1", &taken)
            .await
            .unwrap();

        let explicit = create_versioned_update(
            &ctx,
            "wf-ver-skip",
            VersionStrategy::Patch,
            &WorkflowChanges {
                version: Some("1.0.1".into()),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(explicit, crate::ApiError::Conflict(_)),
            "{explicit:?}"
        );

        let generated = create_versioned_update(
            &ctx,
            "wf-ver-skip",
            VersionStrategy::Patch,
            &WorkflowChanges::default(),
            false,
        )
        .await
        .unwrap();
        assert_eq!(generated, "1.0.2");
    }
}
