//! Agent composition helpers: template resolution, defaults, mentions,
//! hooks and run-parameter resolution.

pub use wf_resource::predefined::agent_templates::MAIN_AGENT_TEMPLATE_ID;

mod hooks;
mod mentions;
mod prompt;
pub mod prompt_update;
mod template_defaults;
#[cfg(test)]
mod tests;

pub use hooks::{agent_hooks_to_loop, from_canonical, resolve_loop_hooks, resolve_run_params};
pub use mentions::{resolve_mentions, MentionReceipt};
pub use prompt::assemble_candidate;
pub use prompt_update::{
    request_prompt_update_decision, resolve_run_params_at_task_boundary,
    PersistedPromptUpdateHandler, PROMPT_UPDATE_INTERACTION_TYPE,
};
pub(crate) use template_defaults::apply_resolved_template;
pub use template_defaults::{
    apply_template_defaults, resolve_and_apply, resolve_template, resolve_workflow_context,
};
