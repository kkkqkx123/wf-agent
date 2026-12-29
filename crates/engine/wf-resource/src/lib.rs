pub mod custom;
pub mod dynamic;
pub mod embedded_assets;
pub mod network;
pub mod predefined;
pub mod registry;
pub mod resource_assembler;
pub mod result;
pub mod template;

pub use custom::{
    load_custom_agent_templates, load_custom_fragments, load_custom_node_templates,
    load_custom_prompts, load_custom_resources, load_custom_tool_descriptions, load_custom_tools,
    load_custom_triggers, load_custom_workflows, register_custom_prompts,
    register_custom_resources, register_custom_tools, register_custom_triggers, CustomResources,
    CustomResourcesPresetConfig, CustomValidationLevel,
};
pub use dynamic::{
    build_system_context, build_user_context, current_time_text, SystemConfig, UserInput,
};
pub use network::{
    build_web_backends, build_web_fetch_backend, FetchBackendRegistry, HttpFetchBackend,
    HttpSearchBackend, NetworkRegistry, SearchAggregationOptions, WebFetchRouter,
    WebSearchAggregator,
};
pub use predefined::resource_assembler::{
    GoalReviewConfig, GoalReviewResourceAssembler, SpecWorkflowConfig,
    SpecWorkflowResourceAssembler,
};
pub use predefined::tool_visibility::{
    builtin_tool_visibility_templates, generic_visibility_text, ACTIVATION_TEMPLATE_ID,
    BLOCK_TEMPLATE_ID, DISCOVERABLE_METADATA_TEMPLATE_ID, GENERAL_DESCRIPTION_TEMPLATE_ID,
};
pub use registry::{
    are_fragments_registered, are_predefined_tool_descriptions_registered,
    are_prompt_templates_registered, list_fragments_by_category, list_templates_by_category,
    register_all, register_fragment, register_item_skip, register_item_strict, register_template,
    templates_depending_on_fragment, unregister_fragment_checked, unregister_predefined_content,
    unregister_template, validate_fragment, RegisterOptions, ResourceAssemblerActivation,
    ResourceKind, ResourceOwners, ResourceRegistries,
};
pub use resource_assembler::{
    install_bundle, merge_agent_config, uninstall_bundle, workflow_edge, AgentTemplateBuilder,
    AssemblerConfig, LoopWorkflowBuilder, ResourceAssembler, ResourceAssemblerConfigField,
    ResourceAssemblerConfigFieldType, ResourceAssemblerMetadata, ResourceBundle,
    ResourceBundleBuilder,
};
pub use result::Summary;
pub use template::{
    builtin_default, render, render_builtin_visibility_fallback, render_template,
    render_template_for_display, render_template_for_model, render_template_with_json_for_display,
    render_template_with_json_variables, render_template_with_metrics, render_visibility_message,
    render_visibility_message_with_metrics, RenderMode, TemplateRenderOptions,
};
