//! Plugin-author contract layer for the wf-agent plugin system.
//!
//! This crate carries only the types a plugin author depends on: the plugin
//! manifest, contribution handler traits, the stable error type, and the C
//! ABI v1 definitions for native plugins. Host-side engine machinery
//! (discovery, activation, contribution registries) lives in `wf-plugin`,
//! which re-exports this crate so existing `wf_plugin::` paths stay valid.

pub mod config;
pub mod contributions;
pub mod error;
pub mod handler_kind;
pub mod manifest;
pub mod native;
pub mod plugin;
pub mod wasm;

pub use config::validate_config_for;
pub use contributions::{
    apply_markdown_rules, parse_middleware_outcome, render_tool_summary, AuthDescriptor,
    CodecHttpRequest, MiddlewareOutcome, NextFn, PluginAuthEvent, PluginAuthNext, PluginAuthOption,
    PluginAuthPrompt, PluginChunkSplitter, PluginCliCommand, PluginCliCondition,
    PluginCompletionItem, PluginCompletionSource, PluginEvalJudge, PluginEventData,
    PluginEventHandler, PluginExecutionContext, PluginIntegrationBackend,
    PluginIntegrationTransport, PluginKeyBinding, PluginLlmAuth, PluginLlmCodec, PluginLlmImages,
    PluginLoginChallenge, PluginLoginStep, PluginMarkdownRule, PluginMetadataExtractor,
    PluginMiddlewareHandler, PluginNodeHandler, PluginNodeResult, PluginPostprocessor,
    PluginRouteSelector, PluginSettingField, PluginSlotContribution, PluginSlotRow,
    PluginTextAnalyzer, PluginToolContext, PluginToolExecutor, PluginToolResult, PluginToolSummary,
    PluginVectorEncoding,
};
pub use error::{PluginError, PluginResult};
pub use handler_kind::HandlerKind;
pub use manifest::{
    PluginLlmProviderDefinition, PluginManifest, PluginModelDiscovery, PluginModelInfo,
    PluginPermission, PluginProviderAuthRef, PluginType, WasmConfig, WASM_DEFAULT_FUEL_LIMIT,
    WASM_DEFAULT_MAX_MODULE_BYTES, WASM_DEFAULT_MEMORY_MAX_MB,
};
pub use native::{
    ContributionRegistrarC, DispatchFn, PluginContextC, WF_ABI_VERSION_V1,
    WF_SUPPORTED_ABI_VERSIONS,
};
#[doc(hidden)]
pub use plugin::__private;
pub use plugin::{NativeRecord, NativeRegistrar, PluginState, WfNativePlugin};
pub use wasm::{
    WasmContributionDecl, WasmMiddlewareDecl, WF_WASM_ABI_VERSION_V1,
    WF_WASM_SUPPORTED_ABI_VERSIONS, WF_WASM_WORLD,
};
