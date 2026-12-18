use super::*;

#[test]
fn llm_requires_profile_id() {
    let missing = validate_node_config("LLM", "n1", Some(&serde_json::json!({})));
    assert_eq!(missing.len(), 1);
    assert!(missing[0].message.contains("profile_id"));

    let ok = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock"})),
    );
    assert!(ok.is_empty());
}

#[test]
fn llm_rejects_zero_budgets() {
    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock", "max_interactions": 0})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("max_interactions"));

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock", "max_tool_calls_per_request": 0})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("max_tool_calls_per_request"));

    assert!(validate_node_config(
            "LLM",
            "n1",
            Some(
                &serde_json::json!({"profile_id": "mock", "max_interactions": 1, "max_tool_calls_per_request": 2}),
            ),
        )
        .is_empty());

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock", "max_interactions": "many"})),
    );
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("execution settings")),
        "non-integer budgets stay owned by the execution-settings type check"
    );
}

#[test]
fn variable_requires_name_and_expression() {
    let errors = validate_node_config("VARIABLE", "n1", Some(&serde_json::json!({})));
    assert_eq!(errors.len(), 2);

    let ok = validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "x", "expression": "${input.a}"})),
    );
    assert!(ok.is_empty());

    let errors = validate_node_config(
        "VARIABLE",
        "n1",
        Some(
            &serde_json::json!({"variable_name": "x", "expression": "1", "variable_type": "nope"}),
        ),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("invalid value"));
}

#[test]
fn script_requires_name_and_valid_risk() {
    let errors = validate_node_config(
        "SCRIPT",
        "n1",
        Some(&serde_json::json!({"script_name": "s", "risk": "nope"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("risk"));

    let ok = validate_node_config(
        "SCRIPT",
        "n1",
        Some(&serde_json::json!({"script_name": "s", "risk": "medium"})),
    );
    assert!(ok.is_empty());
}

#[test]
fn context_processor_fold_selector_must_be_boolean() {
    assert!(validate_node_config(
        "CONTEXT_PROCESSOR",
        "n1",
        Some(&serde_json::json!({"fold": true})),
    )
    .is_empty());
    assert!(validate_node_config("CONTEXT_PROCESSOR", "n1", None).is_empty());
    let errors = validate_node_config(
        "CONTEXT_PROCESSOR",
        "n1",
        Some(&serde_json::json!({"fold": "yes"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("boolean"));
}

#[test]
fn fork_requires_branches() {
    assert_eq!(
        validate_node_config("FORK", "f", Some(&serde_json::json!({}))).len(),
        1
    );
    let errors = validate_node_config("FORK", "f", Some(&serde_json::json!({"fork_paths": []})));
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("fork_paths"));

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_paths": [{"path_id": "p1"}]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("child_node_id"));

    assert!(validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_paths": [{"path_id": "p1", "child_node_id": "n1"}]})),
    )
    .is_empty());

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({
            "fork_paths": [{"path_id": "p1", "child_node_id": "n1"}],
            "message_inputs": [{"source_context_id": "chat"}]
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("internal_name"));

    assert!(validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({
            "fork_paths": [{"path_id": "p1", "child_node_id": "n1"}],
            "message_inputs": [{"source_context_id": "chat", "internal_name": "seeded"}]
        })),
    )
    .is_empty());
}

#[test]
fn join_requires_path_ids() {
    assert_eq!(
        validate_node_config("JOIN", "j", Some(&serde_json::json!({}))).len(),
        1
    );

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_path_ids": ["p1"], "main_path_id": "p2"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("main_path_id"));

    assert!(validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_path_ids": ["p1"], "join_strategy": "wait_for_all"})),
    )
    .is_empty());
}

#[test]
fn subgraph_requires_id() {
    assert_eq!(
        validate_node_config("SUBGRAPH", "s", Some(&serde_json::json!({}))).len(),
        1
    );

    assert!(validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({"subgraph_id": "wf-1"})),
    )
    .is_empty());

    let errors = validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({
            "subgraph_id": "wf-1",
            "variable_inputs": [{"source_path": "a"}],
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("internal_name"));
}

#[test]
fn user_interaction_requires_prompt_and_operation() {
    assert_eq!(
        validate_node_config("USER_INTERACTION", "u", Some(&serde_json::json!({}))).len(),
        2
    );

    let errors = validate_node_config(
        "USER_INTERACTION",
        "u",
        Some(&serde_json::json!({"prompt": "confirm?"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("operation_type"));

    assert!(validate_node_config(
        "USER_INTERACTION",
        "u",
        Some(&serde_json::json!({"prompt": "confirm?", "operation_type": "update_variables"})),
    )
    .is_empty());
}

#[test]
fn agent_loop_requires_definition() {
    assert_eq!(
        validate_node_config("AGENT_LOOP", "a", Some(&serde_json::json!({}))).len(),
        1
    );

    assert!(validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({"agent_loop_id": "loop-1"})),
    )
    .is_empty());

    assert!(validate_node_config(
            "AGENT_LOOP",
            "a",
            Some(&serde_json::json!({"inline_definition": {"id": "a1", "name": "agent", "config": {"profile_id": "mock"}}})),
        )
        .is_empty());

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({"inline_definition": {"id": "a1", "name": "agent"}})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("config"));
}

#[test]
fn route_requires_conditions() {
    assert_eq!(
        validate_node_config("ROUTE", "r", Some(&serde_json::json!({}))).len(),
        1
    );

    let errors = validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({"conditions": [{"expression": "${a} > 1"}]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("target_node_id"));

    assert!(validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({"conditions": [{
            "expression": "${a} > 1",
            "target_node_id": "next"
        }]})),
    )
    .is_empty());
}

#[test]
fn known_types_without_field_validators_pass() {
    assert!(validate_node_config("START", "s", Some(&serde_json::json!({}))).is_empty());
    assert!(validate_node_config("END", "e", Some(&serde_json::json!({}))).is_empty());
    assert!(validate_node_config("LOOP_START", "ls", Some(&serde_json::json!({}))).is_empty());
}

#[test]
fn plugin_node_types_pass_without_config_inspection() {
    assert!(validate_node_config("LLMM", "n1", Some(&serde_json::json!({}))).is_empty());
    assert!(validate_node_config("git-clone", "n2", None).is_empty());
    assert!(
        validate_node_config("Acme.Step", "n3", Some(&serde_json::json!({"any": 1}))).is_empty()
    );
}

#[test]
fn llm_validates_message_handoff_modes() {
    assert!(validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "message_inputs": [{"source_context_id": "sender", "include_history": true}],
            "message_outputs": [{"target_context_id": "shared", "output_mode": "append"}],
            "include_history": true,
            "output_mode": "replace",
        })),
    )
    .is_empty());

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "message_inputs": [{"source_context_id": ""}],
        })),
    );
    assert!(errors
        .iter()
        .any(|e| e.message.contains("source_context_id")));

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "message_outputs": [{"target_context_id": "shared", "output_mode": "merge"}],
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("output_mode")));

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {"config": {"profile_id": "mock"}},
            "message_inputs": [{"source_context_id": "sender", "include_history": "yes"}],
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("include_history")));
}

#[test]
fn llm_rejects_invalid_typed_fields() {
    let ok = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock", "dead_loop_detection": {"enabled": true}})),
    );
    assert!(ok.is_empty());

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({"profile_id": "mock", "dead_loop_detection": "bogus"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("dead_loop_detection"));
}

#[test]
fn llm_rejects_invalid_typed_enhancement_fields() {
    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "dead_loop_detection": {"enabled": "yes"},
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("dead_loop_detection"));

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "generation": {"temperature": "hot"},
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("generation"));

    let errors = validate_node_config(
        "LLM",
        "n1",
        Some(&serde_json::json!({
            "profile_id": "mock",
            "max_tool_calls_per_request": "many",
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("execution settings"));
}

#[test]
fn agent_loop_validates_inline_agent_config() {
    let ok = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {"profile_id": "mock", "max_iterations": 3},
            },
        })),
    );
    assert!(ok.is_empty());

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({"inline_definition": "a1"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("inline_definition"));

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {"profile_id": "mock", "max_iterations": "many"},
            },
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("inline agent config"));
}

#[test]
fn validate_all_collects_from_iterator() {
    let nodes: Vec<(&str, &str, Option<Value>)> = vec![
        ("n1", "LLM", Some(serde_json::json!({}))),
        (
            "n2",
            "SCRIPT",
            Some(serde_json::json!({"script_name": "s", "risk": "medium"})),
        ),
    ];
    let tuples: Vec<(&str, &str, Option<&Value>)> = nodes
        .iter()
        .map(|(id, ty, cfg)| (*id, *ty, cfg.as_ref()))
        .collect();
    let issues = validate_all_node_configs(&tuples);
    assert_eq!(issues.len(), 1);
    assert!(issues[0].message.contains("profile_id"));
}

#[test]
fn variable_rejects_bad_names_and_paths() {
    assert!(validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "__secret", "expression": "1"})),
    )
    .is_empty());

    let errors = validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "9bad", "expression": "1"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("variable_name"));

    let errors = validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "x", "expression": "hello ${} world"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].field.contains("expression"));

    let errors = validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "x", "expression": "hello ${unclosed world"})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("unterminated"));

    assert!(validate_node_config(
        "VARIABLE",
        "n1",
        Some(&serde_json::json!({"variable_name": "x", "expression": "${user.name} done"})),
    )
    .is_empty());
}

#[test]
fn route_accepts_default_only_and_rejects_bad_syntax() {
    assert!(validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({"default_target_node_id": "end"})),
    )
    .is_empty());

    let errors = validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({"conditions": [{
            "expression": "eq(a)",
            "target_node_id": "next"
        }]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("condition expression"));

    let errors = validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({
            "conditions": [{"expression": "eq(a, 1)", "target_node_id": "end"}],
            "default_target_node_id": "end",
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("duplicates the default"));

    let errors = validate_node_config(
        "ROUTE",
        "r",
        Some(&serde_json::json!({
            "conditions": [{"expression": "nope_fn(a, b)", "target_node_id": "next"}],
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("Unknown condition function"));
}

#[test]
fn tool_visibility_shape_is_checked() {
    assert!(validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"action": "block", "tool_ids": ["shell"]})),
    )
    .is_empty());
    assert!(validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"tool_ids": ["shell"]})),
    )
    .is_empty());

    let errors = validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"action": "hide", "tool_ids": ["shell"]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("action"));

    let errors = validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"action": "block", "tool_ids": []})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("tool_ids"));

    let errors = validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"action": "block", "tool_ids": ["a", "a"]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("more than once"));

    let errors = validate_node_config(
        "TOOL_VISIBILITY",
        "t",
        Some(&serde_json::json!({"action": "block", "tool_ids": [""]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].field.contains("tool_ids"));
}

#[test]
fn fork_rejects_duplicate_and_invalid_path_ids() {
    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_paths": [
            {"path_id": "p1", "child_node_id": "a"},
            {"path_id": "p1", "child_node_id": "b"},
        ]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("duplicate"));

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_paths": [
            {"path_id": "9bad", "child_node_id": "a"},
        ]})),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("invalid path_id"));
}

#[test]
fn join_rejects_duplicate_and_bad_threshold() {
    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_path_ids": ["p1", "p1"]})),
    );
    assert!(errors.iter().any(|e| e.message.contains("duplicate")));

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({
            "fork_path_ids": ["p1", "p2"],
            "join_strategy": "wait_for_n",
            "threshold": 5,
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("threshold"));

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({
            "fork_path_ids": ["p1"],
            "join_strategy": "wait_for_n",
            "threshold": 0,
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("threshold"));

    assert!(validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({
            "fork_path_ids": ["p1", "p2"],
            "join_strategy": "wait_for_n",
            "threshold": 1,
        })),
    )
    .is_empty());
}

#[test]
fn subgraph_rejects_bad_mapping_format() {
    let errors = validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({
            "subgraph_id": "wf-1",
            "variable_inputs": [{"source_path": "a..b", "internal_name": "x"}],
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("source_path"));

    let errors = validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({
            "subgraph_id": "wf-1",
            "variable_inputs": [
                {"source_path": "a", "internal_name": "x"},
                {"source_path": "b", "internal_name": "x"},
            ],
        })),
    );
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("more than once"));

    assert!(validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({
            "subgraph_id": "wf-1",
            "variable_inputs": [{"source_path": "a", "internal_name": "__x"}],
        })),
    )
    .is_empty());
    assert!(validate_node_config(
        "SUBGRAPH",
        "s",
        Some(&serde_json::json!({
            "subgraph_id": "wf-1",
            "variable_outputs": [{"internal_name": "x", "target_path": "__secret"}],
        })),
    )
    .is_empty());
}

#[test]
fn agent_loop_inline_requires_profile_and_ranges() {
    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {"profile_id": "", "max_iterations": 5},
            },
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("profile_id")));

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {"profile_id": "mock", "max_iterations": 0},
            },
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("max_iterations")));

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {"profile_id": "mock", "tool_call_protocol": "yaml"},
            },
        })),
    );
    assert!(errors
        .iter()
        .any(|e| e.message.contains("tool_call_protocol")));

    let errors = validate_node_config(
        "AGENT_LOOP",
        "a",
        Some(&serde_json::json!({
            "inline_definition": {
                "id": "a1",
                "name": "agent",
                "config": {
                    "profile_id": "mock",
                    "available_tools": {"available": [""]},
                },
            },
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("tool name")));
}

#[test]
fn loop_start_accepts_empty_and_validates_fields() {
    assert!(validate_node_config("LOOP_START", "ls", Some(&serde_json::json!({}))).is_empty());
    assert!(validate_node_config(
        "LOOP_START",
        "ls",
        Some(&serde_json::json!({"loop_id": "l1", "max_iterations": 3})),
    )
    .is_empty());
    let errors = validate_node_config(
        "LOOP_START",
        "ls",
        Some(&serde_json::json!({"loop_id": "", "max_iterations": "many"})),
    );
    assert!(errors.iter().any(|e| e.message.contains("loop_id")));
    assert!(errors.iter().any(|e| e.message.contains("max_iterations")));
    let errors = validate_node_config(
        "LOOP_START",
        "ls",
        Some(&serde_json::json!({
            "loop_id": "l1",
            "break_condition": "eq(",
            "data_source": {"iterable": true, "variable_name": "9bad"},
            "variable_inputs": [{"source_path": "a", "internal_name": "x"}, {"source_path": "b", "internal_name": "x"}],
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("break_condition")));
    assert!(errors.iter().any(|e| e.message.contains("iterable")));
    assert!(errors.iter().any(|e| e.message.contains("variable_name")));
    assert!(errors.iter().any(|e| e.message.contains("more than once")));
}

#[test]
fn loop_end_validates_ids_and_break_condition() {
    assert!(validate_node_config("LOOP_END", "le", Some(&serde_json::json!({}))).is_empty());
    assert!(validate_node_config(
        "LOOP_END",
        "le",
        Some(&serde_json::json!({"loop_id": "l1", "loop_start_node_id": "ls"})),
    )
    .is_empty());
    let errors = validate_node_config(
        "LOOP_END",
        "le",
        Some(&serde_json::json!({"loop_id": "", "loop_start_node_id": "", "break_condition": 1})),
    );
    assert!(errors.iter().any(|e| e.message.contains("loop_id")));
    assert!(errors
        .iter()
        .any(|e| e.message.contains("loop_start_node_id")));
    assert!(errors.iter().any(|e| e.message.contains("break_condition")));
}

#[test]
fn dynamic_fork_requires_items_and_caps() {
    let ok = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_mode": "dynamic", "items": "${docs}"})),
    );
    assert!(ok.is_empty(), "minimal dynamic fork passes: {ok:?}");

    let ok = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({
            "fork_mode": "dynamic",
            "items": "${docs}",
            "max_items": 50,
            "max_parallelism": 4,
            "item_key": "doc",
            "index_key": "i",
            "fork_strategy": "parallel",
        })),
    );
    assert!(ok.is_empty(), "full dynamic fork passes: {ok:?}");

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_mode": "dynamic"})),
    );
    assert!(errors.iter().any(|e| e.message.contains("items")));

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({
            "fork_mode": "dynamic",
            "items": "${docs}",
            "fork_paths": [{"path_id": "p1", "child_node_id": "a"}],
        })),
    );
    assert!(errors
        .iter()
        .any(|e| e.message.contains("mutually exclusive")));

    for bad in [
        serde_json::json!({"fork_mode": "dynamic", "items": "${docs}", "max_items": 0}),
        serde_json::json!({"fork_mode": "dynamic", "items": "${docs}", "max_items": 1001}),
        serde_json::json!({"fork_mode": "dynamic", "items": "${docs}", "max_parallelism": 0}),
        serde_json::json!({"fork_mode": "dynamic", "items": "${docs}", "item_key": "9bad"}),
        serde_json::json!({"fork_mode": "dynamic", "items": "${docs}", "item_key": "x", "index_key": "x"}),
    ] {
        let errors = validate_node_config("FORK", "f", Some(&bad));
        assert!(!errors.is_empty(), "bad dynamic fork must fail: {bad}");
    }

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({"fork_mode": "sideways"})),
    );
    assert!(errors.iter().any(|e| e.message.contains("fork_mode")));

    let errors = validate_node_config(
        "FORK",
        "f",
        Some(&serde_json::json!({
            "fork_paths": [{"path_id": "p1", "child_node_id": "a"}],
            "items": "${docs}",
        })),
    );
    assert!(errors.iter().any(|e| e.message.contains("fork_mode")));
}

#[test]
fn join_accepts_fork_id_pairing() {
    let ok = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_id": "fork1", "join_strategy": "wait_for_all"})),
    );
    assert!(ok.is_empty(), "fork_id pairing passes: {ok:?}");

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_id": "fork1", "fork_path_ids": ["p1"]})),
    );
    assert!(errors
        .iter()
        .any(|e| e.message.contains("mutually exclusive")));

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_id": "fork1", "main_path_id": "p1"})),
    );
    assert!(errors.iter().any(|e| e.message.contains("main_path_id")));

    let errors = validate_node_config(
        "JOIN",
        "j",
        Some(&serde_json::json!({"fork_id": "fork1", "threshold": 0})),
    );
    assert!(errors.iter().any(|e| e.message.contains("threshold")));
}
