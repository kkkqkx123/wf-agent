//! Unified node template handling at the composition boundary.
//!
//! Nodes carry no template reference in the static schema, so the reference
//! travels inside the node config blob under `template_id` (or the legacy
//! `node_template_id` key), optionally pinned with `template_version`.
//! Template `default_config` supplies defaults under explicit node keys:
//! explicit node fields always win. Only JSON objects merge; non-object
//! defaults apply solely when the node has no config.

use wf_core::registry::Registry;
use wf_resource::registry::ResourceRegistries;
use wf_storage::adapter::node_template::NodeTemplateStorageAdapter;
use wf_types::workflow::NodeTemplate;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Config key carrying the pinned node template version.
pub const TEMPLATE_VERSION_KEY: &str = "template_version";

/// Config keys inspected for a node template reference, in order.
pub const NODE_TEMPLATE_KEYS: &[&str] = &["template_id", "node_template_id"];

/// Extract a template reference from a node config blob.
pub fn extract_template_id(config: Option<&serde_json::Value>) -> Option<String> {
    let config = config?;
    let map = config.as_object()?;
    NODE_TEMPLATE_KEYS.iter().find_map(|key| {
        map.get(*key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    })
}

/// Deep merge template defaults under explicit node config. Explicit leaf
/// values win; nested objects merge recursively.
pub fn apply_node_template_defaults(
    explicit: &serde_json::Value,
    template: &NodeTemplate,
) -> serde_json::Value {
    let Some(defaults) = template.default_config.as_ref() else {
        return explicit.clone();
    };
    merge_under(explicit, defaults)
}

fn merge_under(explicit: &serde_json::Value, defaults: &serde_json::Value) -> serde_json::Value {
    match (explicit, defaults) {
        (serde_json::Value::Object(explicit_map), serde_json::Value::Object(default_map)) => {
            let mut merged = default_map.clone();
            for (key, value) in explicit_map {
                if key == "template_id" || key == "node_template_id" || key == TEMPLATE_VERSION_KEY
                {
                    continue;
                }
                let merged_value = match merged.get(key) {
                    Some(base) => merge_under(value, base),
                    None => value.clone(),
                };
                merged.insert(key.clone(), merged_value);
            }
            serde_json::Value::Object(merged)
        }
        _ => explicit.clone(),
    }
}

/// Apply node template defaults to every node in a workflow definition
/// whose config carries a template reference.
///
/// A reference pinned with `template_version` resolves from the stored
/// snapshot of that version, so later template edits cannot drift the
/// resolved config. An unpinned reference resolves from the live
/// registry. An unknown template id or a missing pinned snapshot is a
/// validation error: the reference was stated explicitly, so resolution
/// must not silently keep the unexpanded config.
pub async fn apply_templates_to_definition(
    ctx: &ApiContext,
    definition: &mut wf_types::workflow::WorkflowDefinition,
) -> ApiResult<()> {
    for node in &mut definition.nodes {
        let template_id = extract_template_id(node.config.as_ref());
        let Some(template_id) = template_id else {
            continue;
        };
        let explicit = node.config.clone().unwrap_or(serde_json::Value::Null);
        let pinned_version = explicit
            .get(TEMPLATE_VERSION_KEY)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let template =
            resolve_referenced_template(ctx, &template_id, pinned_version.as_deref()).await?;
        node.config = Some(apply_node_template_defaults(&explicit, &template));
    }
    Ok(())
}

/// Load the node template one node config references, pinned to a stored
/// version when the config states one.
async fn resolve_referenced_template(
    ctx: &ApiContext,
    template_id: &str,
    pinned_version: Option<&str>,
) -> ApiResult<NodeTemplate> {
    if let Some(label) = pinned_version {
        wf_types::version::parse_business_version(label).map_err(ApiError::Validation)?;
        let stored = ctx
            .storage
            .node_template
            .load_version(template_id, label)
            .await?
            .ok_or_else(|| {
                crate::not_found("node_template_version", &format!("{template_id}:v{label}"))
            })?;
        return Ok(NodeTemplate {
            id: stored.id.to_string(),
            name: stored.name,
            description: stored.description.unwrap_or_default(),
            node_type: stored.node_type,
            default_config: stored.default_config,
            version: stored.version,
        });
    }
    ctx.registries
        .node_templates
        .get(template_id)
        .map(|template| template.as_ref().clone())
        .ok_or_else(|| ApiError::Validation(format!("node template '{template_id}' not found")))
}

/// Resolve a node config against the registry: unknown template ids leave the
/// config untouched, matching the agent unknown-id behavior.
pub fn resolve_node_config(
    regs: &ResourceRegistries,
    template_id: &str,
    explicit: &serde_json::Value,
) -> serde_json::Value {
    let Some(template) = regs
        .node_templates
        .get(template_id)
        .map(|t| t.as_ref().clone())
    else {
        return explicit.clone();
    };
    apply_node_template_defaults(explicit, &template)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_core::registry::MutableRegistry;

    fn node_template() -> NodeTemplate {
        NodeTemplate {
            id: "nt-llm".into(),
            name: "llm".into(),
            description: String::new(),
            node_type: "LLM".into(),
            default_config: Some(serde_json::json!({
                "profile_id": "default",
                "generation": {"temperature": 0.2},
            })),
            version: None,
        }
    }

    #[test]
    fn explicit_fields_win_over_template_defaults() {
        let explicit = serde_json::json!({"profile_id": "mock"});
        let merged = apply_node_template_defaults(&explicit, &node_template());
        assert_eq!(merged["profile_id"], "mock");
        assert_eq!(merged["generation"]["temperature"], 0.2);
    }

    #[test]
    fn template_reference_keys_are_recognized() {
        let config = serde_json::json!({"template_id": "nt-llm"});
        assert_eq!(
            extract_template_id(Some(&config)).as_deref(),
            Some("nt-llm")
        );
        let legacy = serde_json::json!({"node_template_id": "nt-llm"});
        assert_eq!(
            extract_template_id(Some(&legacy)).as_deref(),
            Some("nt-llm")
        );
        assert!(extract_template_id(None).is_none());
    }

    #[test]
    fn unknown_template_id_leaves_config_untouched() {
        let regs = ResourceRegistries::new();
        let explicit = serde_json::json!({"profile_id": "mock"});
        let resolved = resolve_node_config(&regs, "missing", &explicit);
        assert_eq!(resolved, explicit);
    }

    #[test]
    fn registered_template_supplies_defaults() {
        let regs = ResourceRegistries::new();
        regs.node_templates
            .register("nt-llm".into(), std::sync::Arc::new(node_template()))
            .expect("register");
        let explicit = serde_json::json!({"profile_id": "mock"});
        let resolved = resolve_node_config(&regs, "nt-llm", &explicit);
        assert_eq!(resolved["profile_id"], "mock");
        assert_eq!(resolved["generation"]["temperature"], 0.2);
    }

    fn definition_with_template_node() -> wf_types::workflow::WorkflowDefinition {
        use wf_types::node::{BaseStaticNode, StaticNodeType};
        wf_types::workflow::WorkflowDefinition {
            id: "wf-1".into(),
            name: "wf".into(),
            description: None,
            r#type: None,
            version: None,
            nodes: vec![
                BaseStaticNode {
                    id: "n1".into(),
                    node_type: StaticNodeType::Llm,
                    name: None,
                    description: None,
                    config: Some(serde_json::json!({
                        "template_id": "nt-llm",
                        "profile_id": "mock",
                    })),
                    execution_config: None,
                },
                BaseStaticNode {
                    id: "n2".into(),
                    node_type: StaticNodeType::Llm,
                    name: None,
                    description: None,
                    config: Some(serde_json::json!({"profile_id": "keep"})),
                    execution_config: None,
                },
            ],
            edges: Vec::new(),
            config: None,
            variables: None,
            input_strict: None,
            triggered_subworkflow_config: None,
            metadata: None,
            created_at: 0,
            updated_at: 0,
            available_tools: None,
            hooks: None,
            layout: None,
        }
    }

    fn make_ctx() -> crate::ApiContext {
        crate::ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            std::sync::Arc::new(ResourceRegistries::new()),
        )
    }

    #[tokio::test]
    async fn definition_nodes_without_reference_are_untouched() {
        let ctx = make_ctx();
        ctx.registries
            .node_templates
            .register("nt-llm".into(), std::sync::Arc::new(node_template()))
            .expect("register");
        let mut definition = definition_with_template_node();
        apply_templates_to_definition(&ctx, &mut definition)
            .await
            .unwrap();
        assert_eq!(
            definition.nodes[0].config.as_ref().unwrap()["profile_id"],
            "mock"
        );
        assert_eq!(
            definition.nodes[0].config.as_ref().unwrap()["generation"]["temperature"],
            0.2
        );
        assert_eq!(
            definition.nodes[1].config.as_ref().unwrap()["profile_id"],
            "keep"
        );
    }

    #[tokio::test]
    async fn unknown_template_reference_fails_resolution() {
        let ctx = make_ctx();
        let mut definition = definition_with_template_node();
        let err = apply_templates_to_definition(&ctx, &mut definition)
            .await
            .unwrap_err();
        assert!(matches!(err, crate::ApiError::Validation(_)), "{err:?}");
    }

    #[tokio::test]
    async fn pinned_template_version_resolves_from_snapshot() {
        let ctx = make_ctx();
        let stored = wf_types::NodeTemplateStorageMetadata {
            id: "nt-llm".into(),
            name: "llm".into(),
            node_type: "LLM".into(),
            description: None,
            version: Some("1.0.0".into()),
            default_config: Some(serde_json::json!({
                "profile_id": "pinned-default",
                "generation": {"temperature": 0.9},
            })),
            derived_from: None,
            created_at: 1000,
            updated_at: 1000,
        };
        ctx.storage
            .node_template
            .save_version(
                "nt-llm",
                "1.0.0",
                wf_types::SnapshotKind::Release,
                "manual",
                &stored,
            )
            .await
            .unwrap();
        let mut definition = definition_with_template_node();
        definition.nodes[0].config = Some(serde_json::json!({
            "template_id": "nt-llm",
            "template_version": "1.0.0",
        }));
        apply_templates_to_definition(&ctx, &mut definition)
            .await
            .unwrap();
        let config = definition.nodes[0].config.as_ref().unwrap();
        assert_eq!(config["profile_id"], "pinned-default");
        assert_eq!(config["generation"]["temperature"], 0.9);
        assert!(config.get("template_version").is_none());
    }
}
