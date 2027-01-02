//! Native plugin C ABI v1 definitions (author-visible contract).
//!
//! Data structures and constants only — host-side loading logic
//! (`load_manifest`, `load_abi_info`, symbol resolution) stays in the host
//! crate `wf-plugin`. Plugin authors consume these types through the
//! `export_plugin!` macro (SDK-1) rather than implementing the ABI by hand.

use std::os::raw::c_char;

pub const WF_ABI_VERSION_V1: u32 = 1;

/// Host ABI versions supported by this host, highest first. Negotiation
/// selects the highest version present in both the plugin declaration and
/// this list.
pub const WF_SUPPORTED_ABI_VERSIONS: [u32; 1] = [WF_ABI_VERSION_V1];

#[repr(C)]
pub struct PluginContextC {
    pub abi_version: u32,
    pub plugin_id: *const c_char,
    pub config_json: *const c_char,
}

/// Callback type for name-keyed behavioral contributions: the host stores
/// the handler under `name` and dispatches by that name later.
pub type RegisterNameFn =
    Option<extern "C" fn(ctx: *mut std::ffi::c_void, name: *const c_char) -> i32>;

/// Callback type for JSON-document contributions: the host parses the
/// NUL-terminated JSON payload into its typed contribution.
pub type RegisterJsonFn =
    Option<extern "C" fn(ctx: *mut std::ffi::c_void, payload_json: *const c_char) -> i32>;

/// Callback type for middleware registration, which also carries a priority.
pub type RegisterMiddlewareFn =
    Option<extern "C" fn(ctx: *mut std::ffi::c_void, phase: *const c_char, priority: i32) -> i32>;

/// Generate `ContributionRegistrarC` and its ordered callback-name list from
/// one field list. Keeping both in one place means the C header mirror test
/// can compare the hand-written header against the actual struct layout.
macro_rules! define_contribution_registrar {
    ($( $(#[$meta:meta])* $field:ident : $ty:ty ),* $(,)?) => {
        #[repr(C)]
        pub struct ContributionRegistrarC {
            pub abi_version: u32,
            pub context: *mut std::ffi::c_void,
            $(
                $(#[$meta])*
                pub $field: $ty,
            )*
        }

        /// Callback field names of [`ContributionRegistrarC`] in struct order.
        ///
        /// `c-api/wf_plugin.h` mirrors this struct by hand; the SDK test
        /// compares the header's callback list element by element against
        /// this constant so a missing, extra, or reordered slot fails loudly.
        pub const CONTRIBUTION_REGISTRAR_CALLBACKS: &[&str] = &[$(stringify!($field)),*];
    };
}

define_contribution_registrar! {
    /// Register a node executor under `name`; dispatched on `node`.
    register_node_type: RegisterNameFn,
    /// Register a tool executor under `name`; dispatched on `tool`.
    register_tool_type: RegisterNameFn,
    /// Register a model codec under `name`; dispatched on `llm-codec`.
    register_llm_provider: RegisterNameFn,
    /// Register a provider authentication implementation under `name`;
    /// dispatched on the `llm-auth` handler type.
    register_llm_auth: RegisterNameFn,
    register_event_handler: RegisterNameFn,
    register_middleware: RegisterMiddlewareFn,
    /// Declarative tool definition (`wf_types::tool::Tool` JSON, null-terminated).
    register_tool: RegisterJsonFn,
    /// Declarative tool description (`ToolDescriptionData` JSON, null-terminated).
    register_tool_description: RegisterJsonFn,
    /// Declarative CLI command (`PluginCliCommand` JSON, null-terminated).
    register_cli_command: RegisterJsonFn,
    /// Static completion source (`PluginCompletionSource` JSON, null-terminated).
    register_completion_source: RegisterJsonFn,
    /// Settings row (`PluginSettingField` JSON, null-terminated).
    register_setting_field: RegisterJsonFn,
    /// Tool summary templates (`PluginToolSummary` JSON, null-terminated).
    register_tool_summary: RegisterJsonFn,
    /// Markdown rewrite rule (`PluginMarkdownRule` JSON, null-terminated).
    register_markdown_rule: RegisterJsonFn,
    /// Image generation implementation under `name`; dispatched on
    /// the `llm-images` handler type.
    register_llm_images: RegisterNameFn,
    /// Declarative LLM connection template (`LlmProviderDefinition` JSON).
    register_llm_provider_definition: RegisterJsonFn,
    /// Declarative workflow (`WorkflowTemplate` JSON, null-terminated).
    register_workflow: RegisterJsonFn,
    /// Declarative prompt (`Template` JSON, null-terminated).
    register_prompt: RegisterJsonFn,
    /// Declarative fragment (`SystemPromptFragment` JSON, null-terminated).
    register_fragment: RegisterJsonFn,
    /// Declarative agent template (`AgentTemplate` JSON, null-terminated).
    register_agent_template: RegisterJsonFn,
    /// Declarative node template (`NodeTemplate` JSON, null-terminated).
    register_node_template: RegisterJsonFn,
    /// Declarative trigger (`TriggerTemplate` JSON, null-terminated).
    register_trigger: RegisterJsonFn,
    /// Full-text analyzer under `name`; dispatched on `text-analyzer`.
    register_text_analyzer: RegisterNameFn,
    /// Vector encoding under `name`; dispatched on `vector-encoding`.
    register_vector_encoding: RegisterNameFn,
    /// Ingest metadata enrichment under `name`; dispatched on `metadata-extractor`.
    register_metadata_extractor: RegisterNameFn,
    /// Semantic chunk splitting under `name`; dispatched on `chunk-splitter`.
    register_chunk_splitter: RegisterNameFn,
    /// Semantic route selection under `name`; dispatched on `route-selector`.
    register_route_selector: RegisterNameFn,
    /// Diversity postprocessing under `name`; dispatched on `postprocessor`.
    register_postprocessor: RegisterNameFn,
    /// Answer scoring under `name`; dispatched on `eval-judge`.
    register_eval_judge: RegisterNameFn,
    /// Sync hook handler under `name`; dispatched on `hook`.
    register_hook_handler: RegisterNameFn,
    /// Declarative external integration backend (`PluginIntegrationBackend`
    /// JSON, null-terminated).
    register_integration_backend: RegisterJsonFn,
    /// Declarative UI slot contribution (`PluginSlotContribution` JSON,
    /// null-terminated).
    register_ui_slot: RegisterJsonFn,
    /// Declarative persistent directory policy (JSON, null-terminated).
    register_workspace_directory: RegisterJsonFn,
}

/// Host dispatch function: calls a registered handler by type and name.
/// Returns 0 on success, non-zero on error.
/// `output_len` is in/out: on input it holds buffer capacity, on output it holds bytes written.
pub type DispatchFn = extern "C" fn(
    handler_type: *const c_char,
    handler_name: *const c_char,
    input_json: *const c_char,
    output_buf: *mut u8,
    output_len: *mut usize,
) -> i32;
