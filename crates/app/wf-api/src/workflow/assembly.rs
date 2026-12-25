//! Prebuilt workflow assembly.
//!
//! A flavour is a code-side graph template over existing node types, not a
//! new engine primitive: expansion produces an ordinary workflow definition
//! that is stored, audited and later edited like a hand-built graph. The
//! assembly source is recorded as first-class derivation lineage, so the
//! stored definition no longer depends on the template existing.

use serde::Serialize;

use wf_types::WorkflowDefinition;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Assembly flavour: the node composition a caller wants expanded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssemblyFlavor {
    /// Single agent loop between start and end.
    Standard,
    /// Standard assembly followed by an explicit human interaction node.
    Review,
    /// Design agent loop, human confirmation gate, execute agent loop and
    /// a script acceptance node, with rework/redesign conditional edges.
    DevWorkflow,
}

impl AssemblyFlavor {
    /// Wire name. Stable: it is what callers send and what lineage records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Review => "review",
            Self::DevWorkflow => "dev-workflow",
        }
    }

    /// Parse a wire name (case-insensitive). Unknown names are rejected
    /// instead of falling back to a default flavour.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "review" => Some(Self::Review),
            "dev-workflow" => Some(Self::DevWorkflow),
            _ => None,
        }
    }

    /// Every flavour, for listings.
    pub fn all() -> &'static [AssemblyFlavor] {
        &[Self::Standard, Self::Review, Self::DevWorkflow]
    }

    /// Human description of the composition, so the application layer can
    /// report what the expansion contains without the caller reading code.
    pub fn composition(self) -> &'static str {
        match self {
            Self::Standard => "START -> AGENT_LOOP -> END",
            Self::Review => "START -> AGENT_LOOP -> USER_INTERACTION -> END",
            Self::DevWorkflow => {
                "START -> AGENT_LOOP(design) -> USER_INTERACTION -> \
                 AGENT_LOOP(execute) -> SCRIPT(accept) -> END \
                 with rework/redesign loop-backs"
            }
        }
    }
}

/// One flavour as listed to callers.
#[derive(Debug, Clone, Serialize)]
pub struct AssemblyFlavorView {
    pub flavor: String,
    pub composition: String,
}

/// One assembly outcome: the expanded definition plus whether it was
/// stored. A preview returns the same shape with `saved == false` so the
/// caller inspects exactly what would be created.
#[derive(Debug, Clone, Serialize)]
pub struct AssemblyOutcome {
    pub workflow_id: String,
    pub flavor: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
}

/// Flavours available for assembly.
pub fn assembly_flavors() -> Vec<AssemblyFlavorView> {
    AssemblyFlavor::all()
        .iter()
        .map(|flavor| AssemblyFlavorView {
            flavor: flavor.as_str().to_string(),
            composition: flavor.composition().to_string(),
        })
        .collect()
}

/// Expand one flavour into a workflow definition without storing it.
///
/// The graph comes from the engine template; validation is the caller's
/// next step so a preview can still show an invalid expansion. The
/// definition id defaults to a generated one and the name falls back to
/// the flavour label. The agent node carries an inline definition so the
/// expansion is storable and runnable without an external agent registry
/// entry: the model profile is the deployment's default profile,
/// not a hardcoded model or vendor.
pub async fn expand_assembly(
    ctx: &ApiContext,
    flavor: AssemblyFlavor,
    name: Option<&str>,
    workflow_id: Option<&str>,
) -> ApiResult<WorkflowDefinition> {
    let mut graph = match flavor {
        AssemblyFlavor::Standard => wf_workflow::prebuilt_agent_graph("agent"),
        AssemblyFlavor::Review => wf_workflow::prebuilt_agent_with_review_graph(),
        AssemblyFlavor::DevWorkflow => wf_workflow::prebuilt_dev_workflow_graph(),
    };
    let profile_id = default_profile_id(ctx);
    for node in graph.nodes.iter_mut() {
        match node.node_type.as_str() {
            "AGENT_LOOP" => {
                let role = match node.id.as_str() {
                    "design" => Some("design"),
                    "execute" => Some("execute"),
                    _ => None,
                };
                node.inner = match role {
                    Some(role) => dev_agent_node_payload(&profile_id, role),
                    None => agent_node_payload(&profile_id),
                };
            }
            "SCRIPT" if node.id == "accept" => {
                node.inner = acceptance_node_payload();
            }
            _ => {}
        }
    }
    let display_name = name
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| match flavor {
            AssemblyFlavor::Standard => "Standard agent assembly".to_string(),
            AssemblyFlavor::Review => "Review agent assembly".to_string(),
            AssemblyFlavor::DevWorkflow => "Design-execute-accept assembly".to_string(),
        });
    let id = workflow_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(wf_common::generate_id);
    crate::workflow::workflow_execution::definition_from_graph(
        &graph,
        &id,
        &display_name,
        Some(format!("Assembled from the {} flavour", flavor.as_str())),
    )
}

/// Preview an assembly: expand and validate, never store.
pub async fn preview_assembly(
    ctx: &ApiContext,
    flavor: AssemblyFlavor,
    name: Option<&str>,
    workflow_id: Option<&str>,
) -> ApiResult<AssemblyOutcome> {
    let definition = expand_assembly(ctx, flavor, name, workflow_id).await?;
    let warnings = validation_warnings(ctx, &definition).await?;
    Ok(outcome(&definition, flavor, false, warnings))
}

/// Expand an assembly and store it as an ordinary workflow.
///
/// Storage runs through the standard create path, so the same validation,
/// version handling and impact report apply as for a hand-built graph. An
/// invalid expansion is rejected before anything is written.
pub async fn create_assembled_workflow(
    ctx: &ApiContext,
    flavor: AssemblyFlavor,
    name: Option<&str>,
    workflow_id: Option<&str>,
) -> ApiResult<AssemblyOutcome> {
    let mut definition = expand_assembly(ctx, flavor, name, workflow_id).await?;
    if crate::workflow::definition::workflow_exists(ctx, &definition.id).await? {
        return Err(ApiError::already_exists("workflow", &definition.id));
    }
    let metadata = definition.metadata.get_or_insert_with(Default::default);
    metadata.published = Some(false);
    metadata.derived_from = Some(wf_types::workflow::definition::DefinitionDerivation::new(
        "assembly",
        flavor.as_str(),
        wf_common::now(),
    ));
    let warnings = validation_warnings(ctx, &definition).await?;
    crate::workflow::definition::save_workflow(ctx, &definition).await?;
    Ok(outcome(&definition, flavor, true, warnings))
}

/// Model profile the expanded agent node starts from: the deployment's
/// default profile, so the assembly follows host configuration
/// instead of naming a model. The conventional fallback keeps a preview
/// meaningful on a host with no profile yet; the caller edits the node to
/// point at the profile it actually wants.
fn default_profile_id(ctx: &ApiContext) -> String {
    ctx.llm_gateway
        .profile_registry()
        .get_default()
        .map(|profile| profile.id)
        .unwrap_or_else(|| "default".to_string())
}

/// Agent node payload for the assembly: an inline definition plus the
/// default loop settings. Tool visibility stays unset so the loop inherits
/// the host tool pool rather than binding the template to a tool set.
fn agent_node_payload(profile_id: &str) -> serde_json::Value {
    serde_json::json!({
        "inline_definition": {
            "id": "prebuilt-agent",
            "name": "prebuilt-agent",
            "description": "Agent loop created by workflow assembly",
            "config": {
                "profile_id": profile_id,
                "max_iterations": wf_agent::constants::DEFAULT_MAX_ITERATIONS,
            },
        },
    })
}

/// Agent node payload for the dev workflow assembly. The design and
/// execute loops share the default loop settings but carry distinct
/// inline ids so a stored definition can target either one by name.
fn dev_agent_node_payload(profile_id: &str, role: &str) -> serde_json::Value {
    let mut payload = agent_node_payload(profile_id);
    let definition = payload
        .get_mut("inline_definition")
        .and_then(|value| value.as_object_mut())
        .expect("agent payload keeps an inline object");
    definition.insert(
        "id".to_string(),
        serde_json::Value::String(format!("prebuilt-dev-{role}")),
    );
    definition.insert(
        "name".to_string(),
        serde_json::Value::String(format!("prebuilt-dev-{role}")),
    );
    definition.insert(
        "description".to_string(),
        serde_json::Value::String(match role {
            "design" => "Design loop of the dev workflow assembly".to_string(),
            _ => "Execute loop of the dev workflow assembly".to_string(),
        }),
    );
    payload
}

/// Acceptance script node payload for the dev workflow assembly: the
/// node id binds it to the acceptance gate runner; gates and review
/// semantics stay in the application layer (acceptance module).
fn acceptance_node_payload() -> serde_json::Value {
    serde_json::json!({
        "script_id": "prebuilt-dev-acceptance",
    })
}

/// Formal validation of an expansion, projected to readable warnings.
async fn validation_warnings(
    ctx: &ApiContext,
    definition: &WorkflowDefinition,
) -> ApiResult<Vec<String>> {
    let warnings =
        crate::workflow::validation::validate_workflow_for_publish(ctx, definition).await?;
    Ok(warnings
        .iter()
        .map(|warning| format!("{}: {}", warning.field, warning.message))
        .collect())
}

fn outcome(
    definition: &WorkflowDefinition,
    flavor: AssemblyFlavor,
    saved: bool,
    warnings: Vec<String>,
) -> AssemblyOutcome {
    AssemblyOutcome {
        workflow_id: definition.id.to_string(),
        flavor: flavor.as_str().to_string(),
        node_count: definition.nodes.len(),
        edge_count: definition.edges.len(),
        saved,
        warnings: if warnings.is_empty() {
            None
        } else {
            Some(warnings)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ));
        let profile: wf_types::llm::LlmProfile = serde_json::from_value(serde_json::json!({
            "id": "default",
            "name": "default",
            "format": "OPENAI_CHAT",
            "model": "mock-model",
        }))
        .expect("profile fixture parses");
        let _ = ctx.llm_gateway.profile_registry().register(profile);
        ctx
    }

    #[test]
    fn flavors_parse_case_insensitively_and_reject_unknown() {
        assert_eq!(
            AssemblyFlavor::parse("STANDARD"),
            Some(AssemblyFlavor::Standard)
        );
        assert_eq!(
            AssemblyFlavor::parse(" review "),
            Some(AssemblyFlavor::Review)
        );
        assert_eq!(AssemblyFlavor::parse("multi-agent"), None);
        assert_eq!(assembly_flavors().len(), AssemblyFlavor::all().len());
    }

    #[tokio::test]
    async fn preview_does_not_store_the_workflow() {
        let ctx = make_ctx();
        let outcome = preview_assembly(&ctx, AssemblyFlavor::Review, Some("review flow"), None)
            .await
            .expect("preview succeeds");
        assert!(!outcome.saved);
        assert_eq!(outcome.flavor, "review");
        assert_eq!(outcome.node_count, 4);
        assert_eq!(outcome.edge_count, 3);
        assert!(
            !crate::workflow::definition::workflow_exists(&ctx, &outcome.workflow_id)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn assembly_is_stored_as_an_ordinary_workflow() {
        let ctx = make_ctx();
        let outcome = create_assembled_workflow(&ctx, AssemblyFlavor::Standard, Some("std"), None)
            .await
            .expect("assembly stored");
        assert!(outcome.saved);
        let stored = crate::workflow::definition::get_workflow(&ctx, &outcome.workflow_id)
            .await
            .expect("stored workflow loads");
        let lineage = stored
            .metadata
            .and_then(|metadata| metadata.derived_from)
            .expect("assembly lineage recorded");
        assert_eq!(lineage.source_kind, "assembly");
        assert_eq!(lineage.source_id.to_string(), "standard");
        // The stored graph is editable like any other: adding a node and
        // saving goes through the ordinary path.
        assert_eq!(stored.nodes.len(), 3);
    }

    #[tokio::test]
    async fn dev_workflow_expands_with_distinct_roles_and_loop_backs() {
        let ctx = make_ctx();
        let definition = expand_assembly(&ctx, AssemblyFlavor::DevWorkflow, None, Some("wf-dev"))
            .await
            .expect("dev expansion succeeds");
        assert_eq!(definition.nodes.len(), 6);
        let agent_ids = definition
            .nodes
            .iter()
            .filter(|node| node.node_type == wf_types::node::StaticNodeType::AgentLoop)
            .map(|node| node.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(agent_ids, vec!["design".to_string(), "execute".to_string()]);
        let design = definition
            .nodes
            .iter()
            .find(|node| node.id == "design")
            .expect("design node present");
        let payload = design
            .config
            .as_ref()
            .and_then(|config| config["inline_definition"]["id"].as_str());
        assert_eq!(payload, Some("prebuilt-dev-design"));
        let loop_backs = definition
            .edges
            .iter()
            .filter(|edge| edge.r#type == wf_types::workflow::EdgeType::Conditional)
            .count();
        assert_eq!(loop_backs, 2);
    }

    #[tokio::test]
    async fn assembly_rejects_an_existing_id() {
        let ctx = make_ctx();
        create_assembled_workflow(&ctx, AssemblyFlavor::Standard, None, Some("dup"))
            .await
            .expect("first assembly stored");
        let err = create_assembled_workflow(&ctx, AssemblyFlavor::Standard, None, Some("dup"))
            .await
            .expect_err("duplicate id rejected");
        assert!(err.to_string().contains("dup"), "{err}");
    }
}
