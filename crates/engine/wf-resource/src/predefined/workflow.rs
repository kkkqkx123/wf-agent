pub mod child;
pub mod registration;

use wf_types::workflow::{Edge, EdgeType, WorkflowMetadata};

/// Shared edge constructor for predefined workflow templates.
pub fn edge(id: &str, source: &str, target: &str) -> Edge {
    Edge {
        id: id.into(),
        source_node_id: source.into(),
        target_node_id: target.into(),
        r#type: EdgeType::Default,
        condition: None,
        label: None,
        description: None,
        weight: None,
        metadata: None,
        error_route: None,
    }
}

/// Shared workflow metadata for predefined templates: system author and
/// category over the given tag set.
pub fn workflow_metadata(tags: &[&str]) -> WorkflowMetadata {
    WorkflowMetadata {
        author: Some("system".into()),
        tags: Some(tags.iter().map(|tag| (*tag).to_string()).collect()),
        category: Some("system".into()),
        ..Default::default()
    }
}

pub use child::prefetch::{
    code_context_tools, create_prefetch_workflow, create_prefetch_workflow_with_tools,
    prefetch_inline_definition, prefetch_inline_definition_with_tools, PREFETCH_AGENT_NODE_ID,
    PREFETCH_END_NODE_ID, PREFETCH_START_NODE_ID, PREFETCH_WORKFLOW_ID,
};

pub use child::fold_summary::{
    create_fold_summary_repress_workflow, create_fold_summary_repress_workflow_with_service,
    create_fold_summary_workflow, create_fold_summary_workflow_with_policy,
    create_fold_summary_workflow_with_service, FOLD_SUMMARY_END_NODE_ID, FOLD_SUMMARY_FOLD_NODE_ID,
    FOLD_SUMMARY_LLM_NODE_ID, FOLD_SUMMARY_REPRESS_WORKFLOW_ID, FOLD_SUMMARY_START_NODE_ID,
    FOLD_SUMMARY_WORKFLOW_ID,
};

pub use child::handoff::{
    create_handoff_workflow, create_handoff_workflow_with_participants,
    create_handoff_workflow_with_prompts, create_handoff_workflow_with_prompts_and_tools,
    create_handoff_workflow_with_prompts_and_toolsets, handoff_default_tools,
    handoff_receiver_inline_definition, handoff_receiver_inline_definition_with_prompt,
    handoff_receiver_inline_definition_with_tools, handoff_sender_inline_definition,
    handoff_sender_inline_definition_with_prompt, handoff_sender_inline_definition_with_tools,
    HANDOFF_END_NODE_ID, HANDOFF_FEEDBACK_VARIABLE, HANDOFF_RECEIVER_AGENT_ID,
    HANDOFF_RECEIVER_AGENT_PROMPT_KEY, HANDOFF_RECEIVER_NODE_ID, HANDOFF_REVISION_VARIABLE,
    HANDOFF_SENDER_AGENT_ID, HANDOFF_SENDER_AGENT_PROMPT_KEY, HANDOFF_SENDER_NODE_ID,
    HANDOFF_SHARED_CONTEXT, HANDOFF_START_NODE_ID, HANDOFF_WORKFLOW_ID,
};

pub use registration::register;
