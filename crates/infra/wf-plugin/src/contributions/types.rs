// Handler traits, payload types, and `NextFn` moved to `wf-plugin-sdk`;
// re-exported here so existing `wf_plugin::contributions::types` paths stay
// valid. `ContributionType` stays host-side: it describes
// registration/override semantics owned by the engine.
pub use wf_plugin_sdk::contributions::{
    apply_cli_input_outcome, apply_markdown_rules, parse_cli_input_outcome, parse_hook_outcome,
    parse_middleware_outcome, render_tool_summary, AuthDescriptor, CliInputOutcome,
    CodecHttpRequest, MiddlewareOutcome, NextFn, PluginAuthEvent, PluginAuthNext, PluginAuthOption,
    PluginAuthPrompt, PluginChunkSplitter, PluginCliCommand, PluginCliCondition,
    PluginCompletionItem, PluginCompletionSource, PluginEvalJudge, PluginEventData,
    PluginEventHandler, PluginExecutionContext, PluginHookHandler, PluginHookOutcome,
    PluginIntegrationBackend, PluginIntegrationTransport, PluginKeyBinding, PluginLlmAuth,
    PluginLlmCodec, PluginLlmImages, PluginLoginChallenge, PluginLoginStep, PluginMarkdownRule,
    PluginMetadataExtractor, PluginMiddlewareHandler, PluginNodeHandler, PluginNodeResult,
    PluginPostprocessor, PluginRouteSelector, PluginSettingField, PluginSlotContribution,
    PluginSlotRow, PluginTextAnalyzer, PluginToolContext, PluginToolExecutor, PluginToolResult,
    PluginToolSummary, PluginVectorEncoding,
};

// ============================================================
// Contribution Type
// ============================================================

/// Every contribution kind a plugin can register, identified on the wire by
/// its kebab-case string (`as_str`). This enum is the single source of truth
/// for contribution type identifiers; validation and record bookkeeping go
/// through it instead of duplicating string literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContributionType {
    NodeType,
    ToolType,
    LlmFormat,
    /// Provider authentication implementation (login / refresh / resolve),
    /// referenced by a provider definition's `auth` segment.
    LlmAuth,
    /// Image generation implementation (`generate_images`). Network
    /// implementations must run on the native backend, like `llm-auth`.
    LlmImages,
    EventHandler,
    Middleware,
    // Declarative resource contributions (payloads from wf-types, no new dependencies)
    Workflow,
    Prompt,
    Fragment,
    AgentTemplate,
    NodeTemplate,
    Trigger,
    ToolDescription,
    Tool,
    /// Full-text analyzer (`text-analyzer`). Advisory only; native-dispatched.
    TextAnalyzer,
    /// Sparse and multi-vector encoders (`vector-encoding`). Advisory only;
    /// native-dispatched.
    VectorEncoding,
    /// Ingest metadata enrichment (`metadata-extractor`). Advisory only;
    /// native-dispatched.
    MetadataExtractor,
    /// Semantic chunk splitting (`chunk-splitter`). Advisory only; native-dispatched.
    ChunkSplitter,
    /// Semantic route selection (`route-selector`). Advisory only; native-dispatched.
    RouteSelector,
    /// Diversity and filtering postprocessing (`postprocessor`). Advisory only;
    /// native-dispatched.
    Postprocessor,
    /// Answer scoring for evaluation (`eval-judge`). Advisory only; native-dispatched.
    EvalJudge,
    /// Sync hook observation (`hook-handler`). The bridge wraps these into
    /// engine hook handlers per the manifest hook mapping; Lua and native
    /// backends dispatch, Wasm exposes no channel.
    HookHandler,
    /// Shared external capability (`integration-backend`): one subprocess
    /// or endpoint plus the tool prefix exposed for it. Execution still
    /// travels through paired `tool` / `tool-type` contributions; the
    /// backend carries the connection-level facts the bridge validates.
    IntegrationBackend,
    /// One user-facing command: slash entry, palette row and help line
    /// share the definition (`cli-command`). Declarative; the host renders.
    CliCommand,
    /// Static completion source for trigger characters (`#`, `@`, `/`).
    CompletionProvider,
    /// One settings row under `plugins.<plugin>.<name>` (`setting-field`).
    SettingField,
    /// Declarative tool-call and tool-result summary templates.
    ToolSummary,
    /// One literal Markdown rewrite applied before rendering.
    MarkdownTransformer,
    /// Declarative structured rows for one UI slot (`ui-slot`). The host
    /// renders; plugins never gain a drawing callback.
    UiSlot,
    WorkspaceDirectory,
}

impl ContributionType {
    /// Kebab-case identifier used in records, validation and manifests.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NodeType => "node-type",
            Self::ToolType => "tool-type",
            Self::LlmFormat => "llm-provider",
            Self::LlmAuth => "llm-auth",
            Self::LlmImages => "llm-images",
            Self::EventHandler => "event-handler",
            Self::Middleware => "middleware",
            Self::Workflow => "workflow",
            Self::Prompt => "prompt",
            Self::Fragment => "fragment",
            Self::AgentTemplate => "agent-template",
            Self::NodeTemplate => "node-template",
            Self::Trigger => "trigger",
            Self::ToolDescription => "tool-description",
            Self::Tool => "tool",
            Self::TextAnalyzer => "text-analyzer",
            Self::VectorEncoding => "vector-encoding",
            Self::MetadataExtractor => "metadata-extractor",
            Self::ChunkSplitter => "chunk-splitter",
            Self::RouteSelector => "route-selector",
            Self::Postprocessor => "postprocessor",
            Self::EvalJudge => "eval-judge",
            Self::HookHandler => "hook-handler",
            Self::IntegrationBackend => "integration-backend",
            Self::CliCommand => "cli-command",
            Self::CompletionProvider => "completion-provider",
            Self::SettingField => "setting-field",
            Self::ToolSummary => "tool-summary",
            Self::MarkdownTransformer => "markdown-transformer",
            Self::UiSlot => "ui-slot",
            Self::WorkspaceDirectory => "workspace-directory",
        }
    }

    /// All contribution types in declaration order.
    pub fn all() -> &'static [Self] {
        &[
            Self::NodeType,
            Self::ToolType,
            Self::LlmFormat,
            Self::LlmAuth,
            Self::LlmImages,
            Self::EventHandler,
            Self::Middleware,
            Self::Workflow,
            Self::Prompt,
            Self::Fragment,
            Self::AgentTemplate,
            Self::NodeTemplate,
            Self::Trigger,
            Self::ToolDescription,
            Self::Tool,
            Self::TextAnalyzer,
            Self::VectorEncoding,
            Self::MetadataExtractor,
            Self::ChunkSplitter,
            Self::RouteSelector,
            Self::Postprocessor,
            Self::EvalJudge,
            Self::HookHandler,
            Self::IntegrationBackend,
            Self::CliCommand,
            Self::CompletionProvider,
            Self::SettingField,
            Self::ToolSummary,
            Self::MarkdownTransformer,
            Self::UiSlot,
            Self::WorkspaceDirectory,
        ]
    }
}

impl std::str::FromStr for ContributionType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        for candidate in Self::all() {
            if candidate.as_str() == s {
                return Ok(*candidate);
            }
        }
        Err(format!("unrecognized contribution type '{s}'"))
    }
}

impl std::fmt::Display for ContributionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
