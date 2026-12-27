use std::sync::Arc;

use wf_types::agent::AgentTemplate;
use wf_types::tool::Tool as ToolDef;
use wf_types::tool_description::ToolDescriptionData;
use wf_types::trigger::TriggerTemplate;
use wf_types::workflow::{NodeTemplate, WorkflowTemplate};
use wf_types::MiddlewarePhase;
use wf_types::SystemPromptFragment;
use wf_types::Template;

use super::types::*;
use crate::error::PluginResult;

/// Registration sink handed to plugins during activation. Every method
/// reports the outcome so `Forbid`-policy conflicts and invalid keys are
/// visible to the caller instead of being silently dropped: a plugin's
/// `register_contributions` should propagate the first error with `?` so
/// activation fails loudly rather than running with missing contributions.
pub trait ContributionRegistrar {
    fn register_node_type(
        &mut self,
        type_name: &str,
        handler: Arc<dyn PluginNodeHandler>,
    ) -> PluginResult<()>;
    fn register_tool_type(
        &mut self,
        type_name: &str,
        executor: Arc<dyn PluginToolExecutor>,
    ) -> PluginResult<()>;
    fn register_llm_provider(
        &mut self,
        name: &str,
        codec: Arc<dyn PluginLlmCodec>,
    ) -> PluginResult<()>;
    /// Register a provider authentication implementation; `name` matches
    /// the `auth.provider` reference of a provider definition.
    fn register_llm_auth(&mut self, name: &str, auth: Arc<dyn PluginLlmAuth>) -> PluginResult<()>;
    /// Register an image generation implementation (`llm-images`).
    fn register_llm_images(
        &mut self,
        name: &str,
        images: Arc<dyn PluginLlmImages>,
    ) -> PluginResult<()>;
    /// Register a declarative LLM connection template. The runtime bridge
    /// writes it into the provider registry on activation and removes it
    /// symmetrically on deactivation.
    fn register_llm_provider_definition(
        &mut self,
        definition: wf_types::llm::LlmProviderDefinition,
    ) -> PluginResult<()>;
    fn register_event_handler(
        &mut self,
        event_type: &str,
        handler: Arc<dyn PluginEventHandler>,
    ) -> PluginResult<()>;
    fn register_middleware(
        &mut self,
        phase: MiddlewarePhase,
        priority: i32,
        handler: Arc<dyn PluginMiddlewareHandler>,
    ) -> PluginResult<()>;
    // Declarative resource contributions (payloads from wf-types, bridged into ResourceRegistries)
    fn register_workflow(&mut self, id: &str, wf: WorkflowTemplate) -> PluginResult<()>;
    fn register_prompt(&mut self, id: &str, template: Template) -> PluginResult<()>;
    fn register_fragment(&mut self, id: &str, fragment: SystemPromptFragment) -> PluginResult<()>;
    fn register_agent_template(&mut self, id: &str, agent: AgentTemplate) -> PluginResult<()>;
    fn register_node_template(&mut self, id: &str, node: NodeTemplate) -> PluginResult<()>;
    fn register_trigger(&mut self, id: &str, trigger: TriggerTemplate) -> PluginResult<()>;
    fn register_tool_description(
        &mut self,
        id: &str,
        description: ToolDescriptionData,
    ) -> PluginResult<()>;
    /// Register an executable tool definition (`ToolRegistry`).
    fn register_tool(&mut self, id: &str, tool: ToolDef) -> PluginResult<()>;
    /// Register one external integration backend: a shared subprocess or
    /// endpoint plus the tool prefix exposed for it. `backend.name` is the
    /// registry key; the bridge validates the transport and namespaces the
    /// backend's tools, while execution keeps traveling through the paired
    /// `tool` / `tool-type` contributions.
    fn register_integration_backend(
        &mut self,
        backend: PluginIntegrationBackend,
    ) -> PluginResult<()>;
    /// Reserve a deferred full-text analyzer; `name` selects the analyzer.
    /// Stage 3 reservation only; the host owns backend translation.
    fn register_text_analyzer(
        &mut self,
        name: &str,
        analyzer: Arc<dyn PluginTextAnalyzer>,
    ) -> PluginResult<()>;
    /// Reserve a deferred sparse or multi-vector encoder. Stage 5
    /// reservation only; the host owns storage and dimension checks.
    fn register_vector_encoding(
        &mut self,
        name: &str,
        encoding: Arc<dyn PluginVectorEncoding>,
    ) -> PluginResult<()>;
    /// Reserve deferred ingest metadata enrichment; `name` selects the
    /// extractor. Advisory only; the host merges suggestions without
    /// changing writes on failure.
    fn register_metadata_extractor(
        &mut self,
        name: &str,
        extractor: Arc<dyn PluginMetadataExtractor>,
    ) -> PluginResult<()>;
    /// Reserve deferred semantic chunk splitting; `name` selects the
    /// splitter. Advisory only; failures fall back to the built-in splitter.
    fn register_chunk_splitter(
        &mut self,
        name: &str,
        splitter: Arc<dyn PluginChunkSplitter>,
    ) -> PluginResult<()>;
    /// Reserve deferred semantic route selection; `name` selects the
    /// selector. Advisory only; failures fall back to keyword rules.
    fn register_route_selector(
        &mut self,
        name: &str,
        selector: Arc<dyn PluginRouteSelector>,
    ) -> PluginResult<()>;
    /// Reserve deferred diversity and filtering postprocessing; `name`
    /// selects the postprocessor. Advisory only; failures keep built-in order.
    fn register_postprocessor(
        &mut self,
        name: &str,
        postprocessor: Arc<dyn PluginPostprocessor>,
    ) -> PluginResult<()>;
    /// Reserve a deferred answer scoring judge; `name` selects the judge.
    /// Advisory only; out-of-range scores are rejected by the caller.
    fn register_eval_judge(
        &mut self,
        name: &str,
        judge: Arc<dyn PluginEvalJudge>,
    ) -> PluginResult<()>;
    /// Register a sync hook handler under a plugin hook name; the runtime
    /// bridge maps it to an engine hook type through the manifest `hooks`
    /// table. Only native and Lua backends dispatch; Wasm has no channel.
    fn register_hook_handler(
        &mut self,
        name: &str,
        handler: Arc<dyn PluginHookHandler>,
    ) -> PluginResult<()>;
    /// Register one user-facing command (slash, palette and help share the
    /// definition). `command.id` is the registry key; a second plugin
    /// claiming the id fails loudly instead of overriding it.
    fn register_cli_command(&mut self, command: PluginCliCommand) -> PluginResult<()>;
    /// Register one static completion source for trigger characters.
    /// `source.id` is the registry key.
    fn register_completion_provider(&mut self, source: PluginCompletionSource) -> PluginResult<()>;
    /// Register one settings row under `plugins.<plugin>.<name>`.
    /// `field.key` is the registry key.
    fn register_setting_field(&mut self, field: PluginSettingField) -> PluginResult<()>;
    /// Register declarative call/result summary templates for one tool.
    /// `summary.tool_name` is the registry key.
    fn register_tool_summary(&mut self, summary: PluginToolSummary) -> PluginResult<()>;
    /// Register one literal Markdown rewrite rule. `rule.id` is the key.
    fn register_markdown_transformer(&mut self, rule: PluginMarkdownRule) -> PluginResult<()>;
    /// Register declarative structured rows for one UI slot.
    /// `contribution.id` is the registry key; the host renders the rows.
    fn register_ui_slot(&mut self, contribution: PluginSlotContribution) -> PluginResult<()>;
    /// Register a declarative persistent directory policy.
    fn register_workspace_directory(&mut self, declaration: serde_json::Value) -> PluginResult<()>;
}
