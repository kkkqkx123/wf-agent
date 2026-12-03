use serde_json::Value;

use super::common::{
    field_path, is_valid_identifier, node_path, require_string, validate_embedded_variable_paths,
    validate_internal_name, validate_variable_path, NodeConfigIssue,
};

fn validate_break_condition(
    node_id: &str,
    node_type: &str,
    config: &Value,
) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    let Some(raw) = config.get("break_condition").filter(|v| !v.is_null()) else {
        return errors;
    };
    let Some(condition) = raw.as_str().filter(|s| !s.trim().is_empty()) else {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "break_condition"),
            format!(
                "Node '{node_id}' ({node_type}) field 'break_condition' must be a non-empty string",
            ),
        ));
        return errors;
    };
    if let Err(reason) = wf_core::condition::ConditionEvaluator::validate_syntax(condition) {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "break_condition"),
            format!("Node '{node_id}' ({node_type}) has an invalid break_condition: {reason}"),
        ));
    }
    for problem in validate_embedded_variable_paths(condition) {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "break_condition"),
            format!("Node '{node_id}' ({node_type}) has {problem}"),
        ));
    }
    errors
}

fn validate_loop_id(node_id: &str, node_type: &str, config: &Value) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    if let Some(raw) = config.get("loop_id").filter(|v| !v.is_null()) {
        match raw.as_str() {
            Some(s) if !s.trim().is_empty() => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "loop_id"),
                format!(
                    "Node '{node_id}' ({node_type}) field 'loop_id' must be a non-empty string",
                ),
            )),
        }
    }
    errors
}

fn validate_max_iterations(
    node_id: &str,
    node_type: &str,
    config: &Value,
) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    if let Some(raw) = config.get("max_iterations").filter(|v| !v.is_null()) {
        if raw.as_u64().is_none() {
            errors.push(NodeConfigIssue::new(
                field_path(node_id, "max_iterations"),
                format!(
                    "Node '{node_id}' ({node_type}) field 'max_iterations' must be an integer >= 0, got: {raw}",
                ),
            ));
        }
    }
    errors
}

fn validate_variable_inputs(
    node_id: &str,
    node_type: &str,
    config: &Value,
) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    let Some(inputs) = config.get("variable_inputs").filter(|v| !v.is_null()) else {
        return errors;
    };
    let Some(arr) = inputs.as_array() else {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "variable_inputs"),
            format!("Node '{node_id}' ({node_type}) field 'variable_inputs' must be an array"),
        ));
        return errors;
    };
    let mut seen = std::collections::HashSet::new();
    for (idx, input) in arr.iter().enumerate() {
        let prefix = format!("nodes.{node_id}.config.variable_inputs[{idx}]");
        let input = Value::Object(input.as_object().cloned().unwrap_or_default());
        if let Some(err) = require_string(node_id, node_type, &input, "source_path", true) {
            errors.push(NodeConfigIssue::new(prefix.clone(), err.message));
        } else if let Some(source) = input.get("source_path").and_then(|v| v.as_str()) {
            if let Some(reason) = validate_variable_path(source) {
                errors.push(NodeConfigIssue::new(
                    format!("{prefix}.source_path"),
                    format!(
                        "Node '{node_id}' ({node_type}) has invalid source_path '{source}': {reason}"
                    ),
                ));
            }
        }
        if let Some(err) = require_string(node_id, node_type, &input, "internal_name", true) {
            errors.push(NodeConfigIssue::new(prefix.clone(), err.message));
        } else if let Some(name) = input.get("internal_name").and_then(|v| v.as_str()) {
            if let Some(reason) = validate_internal_name(name) {
                errors.push(NodeConfigIssue::new(
                    format!("{prefix}.internal_name"),
                    format!("Node '{node_id}' ({node_type}) has invalid internal_name: {reason}"),
                ));
            } else if !seen.insert(name.to_string()) {
                errors.push(NodeConfigIssue::new(
                    format!("{prefix}.internal_name"),
                    format!(
                        "Node '{node_id}' ({node_type}) maps internal_name '{name}' more than once"
                    ),
                ));
            }
        }
    }
    errors
}

fn validate_data_source(node_id: &str, node_type: &str, config: &Value) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    let Some(source) = config.get("data_source").filter(|v| !v.is_null()) else {
        return errors;
    };
    let Some(obj) = source.as_object() else {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "data_source"),
            format!("Node '{node_id}' ({node_type}) field 'data_source' must be an object"),
        ));
        return errors;
    };
    if let Some(iterable) = obj.get("iterable").filter(|v| !v.is_null()) {
        match iterable {
            Value::Array(_) | Value::Object(_) | Value::Number(_) | Value::String(_) => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "data_source.iterable"),
                format!(
                    "Node '{node_id}' ({node_type}) field 'data_source.iterable' must be an array, object, number, string, or variable expression"
                ),
            )),
        }
    }
    if let Some(name) = obj.get("variable_name").filter(|v| !v.is_null()) {
        match name.as_str() {
            Some(s) if is_valid_identifier(s) => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "data_source.variable_name"),
                format!(
                    "Node '{node_id}' ({node_type}) field 'data_source.variable_name' must start with a letter or '_' and contain only letters, digits or '_'"
                ),
            )),
        }
    }
    errors
}

pub(crate) fn validate_loop_start_node(
    node_id: &str,
    node_type: &str,
    config: Option<&Value>,
) -> Vec<NodeConfigIssue> {
    let Some(config) = config.and_then(|c| c.as_object()) else {
        return Vec::new();
    };
    let config = Value::Object(config.clone());
    let mut errors = Vec::new();
    errors.extend(validate_loop_id(node_id, node_type, &config));
    errors.extend(validate_max_iterations(node_id, node_type, &config));
    errors.extend(validate_break_condition(node_id, node_type, &config));
    errors.extend(validate_data_source(node_id, node_type, &config));
    errors.extend(validate_variable_inputs(node_id, node_type, &config));
    errors
}

pub(crate) fn validate_loop_end_node(
    node_id: &str,
    node_type: &str,
    config: Option<&Value>,
) -> Vec<NodeConfigIssue> {
    let Some(config) = config.and_then(|c| c.as_object()) else {
        return Vec::new();
    };
    let config = Value::Object(config.clone());
    let mut errors = Vec::new();
    errors.extend(validate_loop_id(node_id, node_type, &config));
    errors.extend(validate_break_condition(node_id, node_type, &config));
    if let Some(raw) = config
        .get("loop_start_node_id")
        .filter(|v| !v.is_null())
    {
        match raw.as_str() {
            Some(s) if !s.trim().is_empty() => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "loop_start_node_id"),
                format!(
                    "Node '{node_id}' ({node_type}) field 'loop_start_node_id' must be a non-empty string"
                ),
            )),
        }
    }
    errors
}

#[allow(dead_code)]
fn require_config(node_id: &str) -> NodeConfigIssue {
    NodeConfigIssue::new(
        node_path(node_id),
        format!("Node '{node_id}' has no config"),
    )
}
