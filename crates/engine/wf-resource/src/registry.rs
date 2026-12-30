use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use wf_core::registry::{ConcurrentRegistry, MutableRegistry, Registry};
use wf_tools::registry::ToolRegistry;
use wf_types::agent::AgentTemplate;
use wf_types::tool_description::ToolDescriptionData;
use wf_types::trigger::TriggerTemplate;
use wf_types::workflow::{NodeTemplate, WorkflowTemplate};
use wf_types::{SystemPromptFragment, Template};

use crate::custom;
use crate::predefined;
use crate::result::Summary;

pub static PREDEFINED_FRAGMENT_IDS: &[&str] = &[
    "fragments.role.assistant",
    "fragments.role.coder",
    "fragments.role.analyst",
    "fragments.capability.general",
    "fragments.capability.general-principles",
    "fragments.capability.coding",
    "fragments.constraint.general",
    "fragments.constraint.general-interaction",
    "fragments.constraint.coding",
    "fragments.constraint.code-safety",
    "fragments.tool-usage.xml-summary",
    "fragments.tool-usage.json-summary",
    "fragments.task-instruction.code-review",
    "fragments.task-instruction.data-analysis",
];

pub static PREDEFINED_PROMPT_IDS: &[&str] = &["system.default", "system.code", "system.agent"];

/// Ids of all predefined tool descriptions, derived from the single-source
/// tool definitions in wf-tools.
pub fn predefined_tool_description_ids() -> Vec<&'static str> {
    wf_tools::predefined::all_tool_ids()
}

#[derive(Debug, Clone)]
pub struct ResourceAssemblerActivation {
    pub id: String,
    pub config: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct RegisterOptions {
    pub skip_if_exists: bool,
    /// Already loaded custom resources. File location and parsing stay at
    /// the bootstrap edge; registration only consumes the loaded data.
    pub custom_resources: Option<crate::custom::types::CustomResources>,
    pub custom_validation_level: crate::custom::types::CustomValidationLevel,
    /// Built-in resource bundle assemblers requested for activation.
    /// Activation itself runs in the runtime (plugin-engine bridge, or
    /// direct assemble plus `install_bundle` when the engine is disabled),
    /// not in `register_all`. The runtime activates these before the
    /// predefined/custom batch below so assembler output wins under
    /// skip-existing semantics; all paths land through the shared
    /// `install_bundle` helper.
    pub resource_assembler_activation: Vec<ResourceAssemblerActivation>,
    /// Optional path to a fragments JSON file that overrides the embedded
    /// defaults. When present, fragments from this file replace same-id
    /// entries from the embedded configuration.
    pub fragments_config_path: Option<String>,
    /// Live code-context service state, used to filter the tools and prefetch
    /// workflow it can actually serve. A live handle rather than a config
    /// snapshot, so recovery is observed instead of frozen.
    pub code_context: Option<wf_integration::SharedCodeContextService>,
}

impl Default for RegisterOptions {
    fn default() -> Self {
        Self {
            skip_if_exists: true,
            custom_resources: None,
            custom_validation_level: crate::custom::types::CustomValidationLevel::default(),
            resource_assembler_activation: Vec::new(),
            fragments_config_path: None,
            code_context: None,
        }
    }
}

impl RegisterOptions {
    pub fn with_custom_resources(
        mut self,
        resources: crate::custom::types::CustomResources,
        level: crate::custom::types::CustomValidationLevel,
    ) -> Self {
        self.custom_resources = Some(resources);
        self.custom_validation_level = level;
        self
    }
}

/// Which registry an ownership record refers to. Mirrors the resource kinds
/// that can be installed through a `ResourceBundle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Workflow,
    Tool,
    Trigger,
    Prompt,
    Fragment,
    ToolDescription,
    NodeTemplate,
    AgentTemplate,
}

impl ResourceKind {
    /// Stable label used in diagnostics.
    pub fn as_str(&self) -> &'static str {
        match self {
            ResourceKind::Workflow => "workflow",
            ResourceKind::Tool => "tool",
            ResourceKind::Trigger => "trigger",
            ResourceKind::Prompt => "prompt",
            ResourceKind::Fragment => "fragment",
            ResourceKind::ToolDescription => "tool_description",
            ResourceKind::NodeTemplate => "node_template",
            ResourceKind::AgentTemplate => "agent_template",
        }
    }
}

/// Tracks which install owner registered each resource, so teardown removes
/// only what that owner installed. Keys are `(kind, id)` pairs; the value is
/// the owner string (plugin id, assembler id, or test owner).
#[derive(Debug, Default)]
pub struct ResourceOwners {
    map: DashMap<(ResourceKind, String), String>,
}

impl ResourceOwners {
    pub fn new() -> Self {
        Self {
            map: DashMap::new(),
        }
    }

    /// Record `owner` as the installer of `(kind, id)`.
    pub fn set(&self, kind: ResourceKind, id: impl Into<String>, owner: impl Into<String>) {
        self.map.insert((kind, id.into()), owner.into());
    }

    /// Owner currently recorded for `(kind, id)`, if any.
    pub fn owner_of(&self, kind: ResourceKind, id: &str) -> Option<String> {
        self.map
            .get(&(kind, id.to_string()))
            .map(|entry| entry.value().clone())
    }

    /// True when `(kind, id)` is recorded under `owner`.
    pub fn is_owned_by(&self, kind: ResourceKind, id: &str, owner: &str) -> bool {
        self.owner_of(kind, id).as_deref() == Some(owner)
    }

    /// Drop the ownership record for `(kind, id)`.
    pub fn remove(&self, kind: ResourceKind, id: &str) -> Option<String> {
        self.map.remove(&(kind, id.to_string())).map(|(_, v)| v)
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn clear(&self) {
        self.map.clear();
    }
}

pub struct ResourceRegistries {
    /// Shared network search backends; plugins append backends here through
    /// the runtime bridge while the tool handler reads a live snapshot.
    pub(crate) network: crate::network::NetworkRegistry,
    /// Shared fetch backends with the same owner-based lifecycle.
    pub(crate) fetch: crate::network::FetchBackendRegistry,
    pub(crate) fragments: ConcurrentRegistry<SystemPromptFragment>,
    /// Unified templateable prompt texts: system-prompt templates
    /// (`system.default` et al.) plus tool-visibility texts (activation/block
    /// announcements, discoverable metadata block, general description).
    pub(crate) templates: ConcurrentRegistry<Template>,
    pub(crate) tool_descriptions: ConcurrentRegistry<ToolDescriptionData>,
    pub(crate) trigger_templates: ConcurrentRegistry<TriggerTemplate>,
    pub(crate) workflows: ConcurrentRegistry<WorkflowTemplate>,
    pub(crate) node_templates: ConcurrentRegistry<NodeTemplate>,
    pub(crate) agent_templates: ConcurrentRegistry<AgentTemplate>,
    /// Install ownership records: which owner installed each `(kind, id)`.
    /// Read by the bundle teardown path so one bundle never removes a
    /// same-id resource installed by another bundle, plugin, or preset.
    pub(crate) owners: ResourceOwners,
}

impl ResourceRegistries {
    pub fn new() -> Self {
        Self {
            network: crate::network::NetworkRegistry::new(),
            fetch: crate::network::FetchBackendRegistry::new(),
            fragments: ConcurrentRegistry::new(),
            templates: ConcurrentRegistry::new(),
            tool_descriptions: ConcurrentRegistry::new(),
            trigger_templates: ConcurrentRegistry::new(),
            workflows: ConcurrentRegistry::new(),
            node_templates: ConcurrentRegistry::new(),
            agent_templates: ConcurrentRegistry::new(),
            owners: ResourceOwners::new(),
        }
    }

    /// Controlled read entry points over the live registries. External crates
    /// reach the backing registries only through these accessors (the fields
    /// are crate-private); writes go through the `upsert_*` / `remove_*`
    /// entry points below.
    pub fn fragments(&self) -> &ConcurrentRegistry<SystemPromptFragment> {
        &self.fragments
    }

    pub fn templates(&self) -> &ConcurrentRegistry<Template> {
        &self.templates
    }

    pub fn tool_descriptions(&self) -> &ConcurrentRegistry<ToolDescriptionData> {
        &self.tool_descriptions
    }

    pub fn trigger_templates(&self) -> &ConcurrentRegistry<TriggerTemplate> {
        &self.trigger_templates
    }

    pub fn workflows(&self) -> &ConcurrentRegistry<WorkflowTemplate> {
        &self.workflows
    }

    pub fn node_templates(&self) -> &ConcurrentRegistry<NodeTemplate> {
        &self.node_templates
    }

    pub fn agent_templates(&self) -> &ConcurrentRegistry<AgentTemplate> {
        &self.agent_templates
    }

    /// Shared network search backends; backends register/unregister through
    /// the network bridge, callers here only need the shared handle.
    pub fn network(&self) -> &crate::network::NetworkRegistry {
        &self.network
    }

    /// Shared fetch backends.
    pub fn fetch(&self) -> &crate::network::FetchBackendRegistry {
        &self.fetch
    }

    /// Controlled write entry points. External crates write only through these
    /// methods; the backing fields above are crate-private.
    pub fn upsert_workflow_template(&self, template: WorkflowTemplate) -> Result<(), String> {
        let id = template.id.clone();
        if self.workflows.has(&id) {
            self.workflows.unregister(&id);
        }
        self.workflows
            .register(id, Arc::new(template))
            .map_err(|e| e.to_string())
    }

    pub fn remove_workflow_template(&self, id: &str) -> bool {
        self.workflows.unregister(id).is_some()
    }

    pub fn register_agent_template(&self, template: AgentTemplate) -> Result<(), String> {
        let id = template.id.to_string();
        self.agent_templates
            .register(id, Arc::new(template))
            .map_err(|e| e.to_string())
    }

    pub fn upsert_agent_template(&self, template: AgentTemplate) -> Result<(), String> {
        let id = template.id.to_string();
        if self.agent_templates.has(&id) {
            self.agent_templates.unregister(&id);
        }
        self.agent_templates
            .register(id, Arc::new(template))
            .map_err(|e| e.to_string())
    }

    pub fn remove_agent_template(&self, id: &str) -> bool {
        self.agent_templates.unregister(id).is_some()
    }

    pub fn register_node_template(&self, template: NodeTemplate) -> Result<(), String> {
        let id = template.id.clone();
        self.node_templates
            .register(id, Arc::new(template))
            .map_err(|e| e.to_string())
    }

    pub fn upsert_node_template(&self, template: NodeTemplate) {
        self.node_templates
            .register_or_replace(template.id.clone(), Arc::new(template));
    }

    pub fn remove_node_template(&self, id: &str) -> bool {
        self.node_templates.unregister(id).is_some()
    }

    pub fn register_trigger_template(&self, template: TriggerTemplate) -> Result<(), String> {
        let name = template.name.clone();
        self.trigger_templates
            .register(name, Arc::new(template))
            .map_err(|e| e.to_string())
    }

    pub fn upsert_trigger_template(&self, template: TriggerTemplate) {
        self.trigger_templates
            .register_or_replace(template.name.clone(), Arc::new(template));
    }

    pub fn remove_trigger_template(&self, name: &str) -> bool {
        self.trigger_templates.unregister(name).is_some()
    }

    /// Atomically upsert one prompt template: the candidate is
    /// fully validated (including fragment reference resolution)
    /// before it replaces any existing entry, so readers never
    /// observe an unregister/register gap. Validation failures
    /// leave the registered template untouched.
    pub fn upsert_prompt_template(&self, template: Template) -> Result<(), String> {
        let id = template.id.clone();
        validate_prompt_template(self, &template).map_err(|e| e.to_string())?;
        self.templates.register_or_replace(id, Arc::new(template));
        Ok(())
    }

    pub fn remove_prompt_template(&self, id: &str) -> bool {
        self.templates.unregister(id).is_some()
    }

    pub fn remove_fragment(&self, id: &str) -> bool {
        self.fragments.unregister(id).is_some()
    }

    pub fn remove_tool_description(&self, id: &str) -> bool {
        self.tool_descriptions.unregister(id).is_some()
    }
}

impl Default for ResourceRegistries {
    fn default() -> Self {
        Self::new()
    }
}

/// Register an item into a registry. Fails if the key already exists.
pub fn register_item_strict<T: Send + Sync>(
    registry: &ConcurrentRegistry<T>,
    key: String,
    item: T,
) -> Summary {
    register_item_inner(registry, key, item, false)
}

/// Register an item into a registry, silently skipping existing keys.
pub fn register_item_skip<T: Send + Sync>(
    registry: &ConcurrentRegistry<T>,
    key: String,
    item: T,
) -> Summary {
    register_item_inner(registry, key, item, true)
}

fn register_item_inner<T: Send + Sync>(
    registry: &ConcurrentRegistry<T>,
    key: String,
    item: T,
    skip_if_exists: bool,
) -> Summary {
    if skip_if_exists && registry.has(&key) {
        return Summary::ok(&key);
    }

    let item = Arc::new(item);
    match registry.register(key.clone(), item) {
        Ok(()) => Summary::ok(key),
        Err(e) => Summary::err(key, e.to_string()),
    }
}

/// Validate and register a single prompt template: invalid templates are
/// reported as failures instead of being silently stored.
/// Fragment references resolve against the live registry so missing
/// compositions fail here instead of at render time.
pub(crate) fn validate_prompt_template(
    regs: &ResourceRegistries,
    template: &Template,
) -> Result<(), String> {
    wf_config::processor::prompt::validate_prompt_template_with_fragments(template, |fid| {
        regs.fragments
            .get(fid)
            .map(|fragment| fragment.variables.clone().unwrap_or_default())
    })
    .map_err(|e| e.to_string())
}

pub fn register_template(
    regs: &ResourceRegistries,
    template: Template,
    skip_if_exists: bool,
) -> Summary {
    let id = template.id.clone();
    if let Err(e) = validate_prompt_template(regs, &template) {
        return Summary::err(&id, e);
    }
    if skip_if_exists {
        register_item_skip(&regs.templates, id, template)
    } else {
        register_item_strict(&regs.templates, id, template)
    }
}

/// Validate and register a single system-prompt fragment (category must be
/// one of `wf_types::FRAGMENT_CATEGORIES`).
pub fn register_fragment(
    regs: &ResourceRegistries,
    fragment: SystemPromptFragment,
    skip_if_exists: bool,
) -> Summary {
    let id = fragment.id.clone();
    if let Err(e) = validate_fragment(&fragment) {
        return Summary::err(&id, e);
    }
    if skip_if_exists {
        register_item_skip(&regs.fragments, id, fragment)
    } else {
        register_item_strict(&regs.fragments, id, fragment)
    }
}

/// Validate a system-prompt fragment's identity, content and category. Shared
/// by the register path and the bundle-install preflight so both enforce one
/// rule set instead of drifting apart.
pub fn validate_fragment(fragment: &SystemPromptFragment) -> Result<(), String> {
    if fragment.id.trim().is_empty() {
        return Err("fragment id must not be empty".to_string());
    }
    if fragment.content.trim().is_empty() {
        return Err(format!("fragment '{}' has empty content", fragment.id));
    }
    if !wf_types::is_valid_fragment_category(&fragment.category) {
        return Err(format!(
            "invalid fragment category '{}' (allowed: {})",
            fragment.category,
            wf_types::FRAGMENT_CATEGORIES.join(", ")
        ));
    }
    Ok(())
}

/// Validate and register trigger candidates in two phases like custom
/// resources: single-template validation first, then competition-scope
/// validation of the merged set against the live registry. Incoming members
/// of a violated scope fail with the scope message; the rest registers.
/// Shared by direct bundle installation and the plugin-engine
/// contribution bridge so both land triggers under identical rules.
pub fn register_trigger_candidates(
    regs: &ResourceRegistries,
    candidates: Vec<TriggerTemplate>,
    skip_if_exists: bool,
) -> Summary {
    let mut total = Summary::new();
    let mut valid: Vec<TriggerTemplate> = Vec::new();
    for trigger in &candidates {
        let key = trigger.name.clone();
        if let Err(e) = wf_config::processor::trigger::validate_trigger_template(trigger) {
            total.merge(Summary::err(&key, e.to_string()));
            continue;
        }
        valid.push(trigger.clone());
    }
    let existing: Vec<TriggerTemplate> = regs
        .trigger_templates
        .list()
        .iter()
        .filter_map(|key| regs.trigger_templates.get(key).map(|t| t.as_ref().clone()))
        .collect();
    let reports = wf_config::processor::trigger::check_trigger_scopes(&existing, &valid);
    let mut rejected: HashMap<String, String> = HashMap::new();
    for report in &reports {
        if report.incoming_names.is_empty() {
            tracing::warn!(
                "pre-existing trigger scope violation without incoming subscriber: {}",
                report.message,
            );
            continue;
        }
        for name in &report.incoming_names {
            rejected
                .entry(name.clone())
                .or_insert_with(|| report.message.clone());
        }
    }
    for trigger in valid {
        if let Some(message) = rejected.remove(&trigger.name) {
            total.merge(Summary::err(&trigger.name, message));
            continue;
        }
        total.merge(if skip_if_exists {
            register_item_skip(&regs.trigger_templates, trigger.name.clone(), trigger)
        } else {
            register_item_strict(&regs.trigger_templates, trigger.name.clone(), trigger)
        });
    }
    total
}

/// Template ids whose declared fragment list references `fragment_id`
/// (dependency tracking for cascade-safe unregistration).
pub fn templates_depending_on_fragment(
    regs: &ResourceRegistries,
    fragment_id: &str,
) -> Vec<String> {
    regs.templates
        .list()
        .into_iter()
        .filter(|id| {
            regs.templates
                .get(id)
                .map(|t| {
                    t.fragments
                        .as_ref()
                        .map(|fragments| fragments.iter().any(|f| f == fragment_id))
                        .unwrap_or(false)
                })
                .unwrap_or(false)
        })
        .collect()
}

/// Unregister a fragment with cascade protection: when any registered
/// template still references the fragment, the request is rejected with the
/// dependent template ids so compositions cannot silently break.
pub fn unregister_fragment_checked(regs: &ResourceRegistries, id: &str) -> Result<(), String> {
    let dependents = templates_depending_on_fragment(regs, id);
    if !dependents.is_empty() {
        return Err(format!(
            "fragment '{}' is still referenced by templates: {}",
            id,
            dependents.join(", ")
        ));
    }
    regs.fragments
        .unregister(id)
        .map(|_| ())
        .ok_or_else(|| format!("fragment not found: {}", id))
}

/// Unregister a prompt template (templates have no dependents; fragments
/// they reference stay registered for other templates).
pub fn unregister_template(regs: &ResourceRegistries, id: &str) -> Summary {
    match regs.templates.unregister(id) {
        Some(_) => Summary::ok(id),
        None => Summary::err(id, format!("template not found: {}", id)),
    }
}

/// Template ids registered under `category`, sorted for stable output.
pub fn list_templates_by_category(regs: &ResourceRegistries, category: &str) -> Vec<String> {
    let mut ids: Vec<String> = regs
        .templates
        .list()
        .into_iter()
        .filter(|id| {
            regs.templates
                .get(id)
                .map(|t| t.category == category)
                .unwrap_or(false)
        })
        .collect();
    ids.sort();
    ids
}

/// Fragment ids registered under `category`, sorted for stable output.
pub fn list_fragments_by_category(regs: &ResourceRegistries, category: &str) -> Vec<String> {
    let mut ids: Vec<String> = regs
        .fragments
        .list()
        .into_iter()
        .filter(|id| {
            regs.fragments
                .get(id)
                .map(|f| f.category == category)
                .unwrap_or(false)
        })
        .collect();
    ids.sort();
    ids
}

/// Register the predefined and config-driven custom resources into the
/// runtime registries.
///
/// Built-in resource bundle assemblers are **not activated here**: the
/// runtime activates the entries listed in
/// `RegisterOptions::resource_assembler_activation` before calling this
/// function (plugin-engine bridge, or direct assemble plus `install_bundle`
/// when the engine is disabled), so assembler output wins under
/// skip-existing semantics and every path lands through the shared
/// `install_bundle` helper.
pub fn register_all(
    regs: &ResourceRegistries,
    tool_registry: &ToolRegistry,
    opts: &RegisterOptions,
) -> Summary {
    let mut total = Summary::new();

    // Custom resources arrive already loaded; file location stays at the
    // bootstrap edge. Registered first so predefined skip_if_exists
    // semantics let custom resources win over built-in defaults.
    if let Some(ref resources) = opts.custom_resources {
        total.merge(custom::register::register_custom_resources(
            regs,
            tool_registry,
            resources.clone(),
            opts.skip_if_exists,
            opts.custom_validation_level,
        ));
    }

    // Predefined resources
    total.merge(predefined::fragments::register(regs, opts));
    total.merge(predefined::prompts::register(regs, opts));
    total.merge(predefined::agent_prompts::register(regs, opts));
    total.merge(predefined::tool_descriptions::register(regs, opts));
    total.merge(predefined::agent_templates::register(regs, opts));
    total.merge(predefined::tools::register(tool_registry, opts));
    total.merge(predefined::workflow::register(regs, opts));
    total.merge(predefined::tool_visibility::register(regs, opts));
    total.merge(predefined::rag::register(regs, opts));

    total
}

// ── helpers ──────────────────────────────────────────────

pub fn are_fragments_registered(regs: &ResourceRegistries) -> bool {
    PREDEFINED_FRAGMENT_IDS
        .iter()
        .all(|id| regs.fragments.has(id))
}

pub fn are_prompt_templates_registered(regs: &ResourceRegistries) -> bool {
    PREDEFINED_PROMPT_IDS
        .iter()
        .all(|id| regs.templates.has(id))
}

pub fn are_predefined_tool_descriptions_registered(regs: &ResourceRegistries) -> bool {
    predefined_tool_description_ids()
        .iter()
        .all(|id| regs.tool_descriptions.has(id))
}

pub fn unregister_predefined_content(regs: &ResourceRegistries) -> Summary {
    let mut total = Summary::new();

    for id in PREDEFINED_FRAGMENT_IDS {
        if regs.fragments.unregister(id).is_some() {
            total.merge(Summary::ok(*id));
        }
    }
    for id in PREDEFINED_PROMPT_IDS {
        if regs.templates.unregister(id).is_some() {
            total.merge(Summary::ok(*id));
        }
    }
    for id in predefined_tool_description_ids() {
        if regs.tool_descriptions.unregister(id).is_some() {
            total.merge(Summary::ok(id));
        }
    }

    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_core::registry::Registry;
    use wf_types::{SystemPromptFragment, Template};

    fn fragment(id: &str, category: &str) -> SystemPromptFragment {
        SystemPromptFragment {
            id: id.into(),
            category: category.into(),
            content: "content".into(),
            description: None,
            variables: None,
        }
    }

    fn template(id: &str, category: &str, fragments: Option<Vec<String>>) -> Template {
        Template {
            id: id.into(),
            name: id.into(),
            description: None,
            category: category.into(),
            content: "Body {{fragments}}".into(),
            variables: None,
            fragments,
        }
    }

    #[test]
    fn register_template_rejects_invalid_category() {
        let regs = ResourceRegistries::new();
        let summary = register_template(&regs, template("t.bad", "nope", None), false);
        assert!(!summary.failed.is_empty());
        assert!(!regs.templates.has("t.bad"));
    }

    #[test]
    fn register_template_accepts_valid_category() {
        let regs = ResourceRegistries::new();
        let summary = register_template(&regs, template("t.ok", "system", None), false);
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        assert!(regs.templates.has("t.ok"));
    }

    #[test]
    fn register_fragment_rejects_invalid_category() {
        let regs = ResourceRegistries::new();
        let summary = register_fragment(&regs, fragment("f.bad", "misc"), false);
        assert!(!summary.failed.is_empty());
        assert!(!regs.fragments.has("f.bad"));
    }

    #[test]
    fn register_fragment_rejects_empty_content() {
        let regs = ResourceRegistries::new();
        let mut empty = fragment("f.empty", "role");
        empty.content = "   ".into();
        let summary = register_fragment(&regs, empty, false);
        assert!(!summary.failed.is_empty());
    }

    #[test]
    fn list_by_category_returns_sorted_ids() {
        let regs = ResourceRegistries::new();
        register_fragment(&regs, fragment("fragments.role.coder", "role"), false);
        register_fragment(&regs, fragment("fragments.role.assistant", "role"), false);
        register_fragment(
            &regs,
            fragment("fragments.capability.general", "capability"),
            false,
        );

        assert_eq!(
            list_fragments_by_category(&regs, "role"),
            vec!["fragments.role.assistant", "fragments.role.coder"]
        );
        assert_eq!(
            list_fragments_by_category(&regs, "capability"),
            vec!["fragments.capability.general"]
        );
        assert!(list_fragments_by_category(&regs, "task-instruction").is_empty());
    }

    #[test]
    fn fragment_dependency_tracking_blocks_cascade_uninstall() {
        let regs = ResourceRegistries::new();
        register_fragment(&regs, fragment("fragments.role.assistant", "role"), false);
        let summary = register_template(
            &regs,
            template(
                "system.custom",
                "system",
                Some(vec!["fragments.role.assistant".into()]),
            ),
            false,
        );
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);

        // Dependency tracking finds the referencing template.
        assert_eq!(
            templates_depending_on_fragment(&regs, "fragments.role.assistant"),
            vec!["system.custom".to_string()]
        );

        // Uninstalling the referenced fragment is rejected.
        let err = unregister_fragment_checked(&regs, "fragments.role.assistant")
            .expect_err("dependent template must block uninstall");
        assert!(err.contains("system.custom"), "{}", err);
        assert!(regs.fragments.has("fragments.role.assistant"));

        // After removing the template the fragment uninstalls cleanly.
        unregister_template(&regs, "system.custom");
        unregister_fragment_checked(&regs, "fragments.role.assistant").expect("unblocked");
        assert!(!regs.fragments.has("fragments.role.assistant"));
    }

    #[test]
    fn unregister_fragment_checked_reports_missing() {
        let regs = ResourceRegistries::new();
        let err =
            unregister_fragment_checked(&regs, "nope").expect_err("missing fragment must error");
        assert!(err.contains("not found"), "{}", err);
    }

    #[test]
    fn list_templates_by_category_filters() {
        let regs = ResourceRegistries::new();
        register_template(&regs, template("system.one", "system", None), false);
        register_template(&regs, template("user.two", "user", None), false);
        assert_eq!(
            list_templates_by_category(&regs, "system"),
            vec!["system.one"]
        );
        assert!(list_templates_by_category(&regs, "rules").is_empty());
    }

    #[test]
    fn upsert_prompt_template_replaces_atomically_and_validates_first() {
        let regs = ResourceRegistries::new();
        regs.upsert_prompt_template(template("system.up", "system", None))
            .expect("first upsert registers");
        assert!(regs.templates.has("system.up"));

        let mut updated = template("system.up", "system", None);
        updated.content = "updated body".into();
        regs.upsert_prompt_template(updated)
            .expect("update upserts");
        assert_eq!(
            regs.templates.get("system.up").expect("present").content,
            "updated body"
        );

        // A candidate that fails validation never replaces the live entry.
        let invalid = template("system.up", "nope", None);
        assert!(regs.upsert_prompt_template(invalid).is_err());
        assert_eq!(
            regs.templates.get("system.up").expect("present").content,
            "updated body"
        );

        // Fragment references resolve at upsert time like registration.
        let missing_fragment = template("system.up2", "system", Some(vec!["f.nope".into()]));
        assert!(regs.upsert_prompt_template(missing_fragment).is_err());
        assert!(!regs.templates.has("system.up2"));
    }

    #[test]
    fn register_template_rejects_missing_fragment() {
        let regs = ResourceRegistries::new();
        let summary = register_template(
            &regs,
            template("system.missing", "system", Some(vec!["f.nope".into()])),
            false,
        );
        assert!(!summary.failed.is_empty());
        assert!(!regs.templates.has("system.missing"));
    }

    #[test]
    fn accessors_expose_live_registry_state() {
        let regs = ResourceRegistries::new();
        regs.upsert_prompt_template(template("system.acc", "system", None))
            .expect("upsert prompt");
        assert!(regs.templates().has("system.acc"));
        assert_eq!(regs.templates().list(), vec!["system.acc".to_string()]);
        assert_eq!(regs.templates().len(), 1);

        regs.remove_prompt_template("system.acc");
        assert!(regs.templates().is_empty());
    }
}
