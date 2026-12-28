pub mod acp;
pub mod approval;
pub mod callback;
pub mod error;
pub mod executor;
pub mod failure_protection;
pub mod filesystem;
pub mod general;
pub mod general_history;
pub mod handlers;
#[cfg(feature = "harness")]
pub mod harness;
pub mod ignore;
pub mod image_blocks;
pub mod managed_backend;
pub mod mcp;
pub mod network;
pub mod patch;
pub mod predefined;
pub mod process_runner;
pub mod protect;
pub mod registry;
pub mod scope_gate;
pub mod sequence_matcher;
pub mod shell;
pub mod skill;
pub mod skill_fs;
pub mod tool_call;
pub mod tool_description_generator;
pub mod tool_exposure;
pub mod tool_failure;
pub mod tool_output;
pub mod tool_schema_formatter;
pub mod web_text;
pub mod workspace;

pub use error::{ToolError, ToolResult};
pub use filesystem::{FsToolConfig, FsToolHandlers};
// Shared edit-diff kernel and read-only preview for approval flows.
pub use filesystem::{
    apply_edits_to_content, compute_edit_diff, generate_display_diff, preview_edits, DisplayDiff,
    EditApplyError, EditDiff, EditPair, EditPreview,
};
pub use general::{GeneralToolInvoker, GENERAL_TOOL_NAME};
pub use handlers::{
    create_default_tool_registry, register_builtin_handlers, BuiltinHandlersConfig,
};
pub use network::{
    ip_is_private_network, network_domains, redact_transport_error, set_network_domains,
    NetworkDomainPolicy, NetworkProxy, NETWORK_DOMAINS_METADATA_KEY,
};
pub use predefined::web::{
    FetchBackendInfo, FetchToolConfig, SearchBackend, SearchBackendInfo, WebFetchBackend,
    WebFetchError, WebFetchQuery, WebFetchResponse, WebSearchBackend, WebSearchError,
    WebSearchQuery, WebSearchResponse, WebSearchResult, WebToolConfig, WEB_FETCH,
    WEB_FETCH_BACKENDS, WEB_SEARCH_BACKENDS,
};
pub use shell::execute_command_handler;
pub use skill::{
    clear_skill_tool_cap, record_skill_tool_cap, skill_tool_cap, SkillLoader, SkillResourceContent,
};
pub use tool_call::ToolCallEvent;
pub use tool_description_generator::{
    discoverable_metadata_options, generate_discoverable_tool_entries_with_options,
    generate_discoverable_tools_metadata_with_options, inject_tool_metadata_block,
    DescriptionStyle, DiscoverableMetadataOptions, DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER,
};
pub use tool_exposure::{
    check_direct_tool_callable, declaration_fingerprint, fingerprint_declarations,
    is_tool_callable, resolve_tool_exposure, AvailablePool, ExposureInput, ExposureResolution,
    ATTEMPT_COMPLETION_TOOL_NAME, SKILL_TOOL_NAME,
};
pub use tool_schema_formatter::ToolSchemaFormatter;
pub use web_text::{
    decode_html_entities, html_to_text, parse_selector, HtmlDocument, HtmlLink, HtmlLinkMode,
    HtmlRenderMode, HtmlRenderOptions, HtmlSelector, HtmlTable,
};
