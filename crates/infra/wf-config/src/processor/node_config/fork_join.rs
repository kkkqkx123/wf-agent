use serde_json::Value;

use super::common::{
    field_not_in, field_path, is_valid_identifier, node_path, require_string, NodeConfigIssue,
};

/// Hard cap for data-parallel fan-out: a dynamic FORK rejects larger item
/// counts instead of truncating, so no branch data is silently dropped.
/// The runtime enforces the same bound; validation reports it early.
pub const MAX_DYNAMIC_FORK_ITEMS: u64 = 1000;

/// Default concurrency when a dynamic FORK omits `max_parallelism`.
/// Bounds resource use; an explicit value always wins.
pub const DEFAULT_MAX_FORK_PARALLELISM: u64 = 8;

pub(crate) fn validate_fork_node(
    node_id: &str,
    node_type: &str,
    config: Option<&Value>,
) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    let Some(config) = config.and_then(|c| c.as_object()) else {
        errors.push(NodeConfigIssue::new(
            node_path(node_id),
            format!("FORK node '{}' has no config", node_id),
        ));
        return errors;
    };
    let config = Value::Object(config.clone());

    let mode = config
        .get("fork_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("static");
    if mode != "static" && mode != "dynamic" {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_mode"),
            format!(
                "FORK node '{}' has invalid fork_mode '{}'; must be \"static\" or \"dynamic\"",
                node_id, mode
            ),
        ));
        return errors;
    }
    if mode == "dynamic" {
        validate_dynamic_fork_config(node_id, &config, &mut errors);
    } else {
        if config.get("items").is_some() {
            errors.push(NodeConfigIssue::new(
                field_path(node_id, "items"),
                format!(
                    "FORK node '{}' sets items without fork_mode \"dynamic\"; data-parallel fan-out requires the dynamic mode",
                    node_id
                ),
            ));
        }
    }

    if mode == "dynamic" {
        if let Some(err) = field_not_in(
            node_id,
            node_type,
            &config,
            "fork_strategy",
            &["serial", "parallel"],
        ) {
            errors.push(err);
        }
        validate_fork_message_inputs(node_id, &config, &mut errors);
        return errors;
    }

    match config.get("fork_paths").and_then(|v| v.as_array()) {
        Some(arr) if arr.is_empty() => errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_paths"),
            format!(
                "FORK node '{}' must define a non-empty fork_paths array",
                node_id
            ),
        )),
        None => errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_paths"),
            format!(
                "FORK node '{}' must define a non-empty fork_paths array",
                node_id
            ),
        )),
        Some(paths) => {
            let mut seen_paths = std::collections::HashSet::new();
            for (idx, path) in paths.iter().enumerate() {
                let path = path.as_object().cloned().unwrap_or_default();
                let path = Value::Object(path);
                if let Some(err) = require_string(node_id, node_type, &path, "path_id", true) {
                    errors.push(NodeConfigIssue::new(
                        format!("nodes.{}.config.fork_paths[{}]", node_id, idx),
                        err.message,
                    ));
                } else if let Some(path_id) = path.get("path_id").and_then(|v| v.as_str()) {
                    if !is_valid_identifier(path_id) {
                        errors.push(NodeConfigIssue::new(
                            format!("nodes.{}.config.fork_paths[{}].path_id", node_id, idx),
                            format!(
                                "FORK node '{}' has invalid path_id '{}'; must start with a letter or '_' and contain only letters, digits or '_'",
                                node_id, path_id
                            ),
                        ));
                    } else if !seen_paths.insert(path_id.to_string()) {
                        errors.push(NodeConfigIssue::new(
                            format!("nodes.{}.config.fork_paths[{}].path_id", node_id, idx),
                            format!(
                                "FORK node '{}' has duplicate path_id '{}'",
                                node_id, path_id
                            ),
                        ));
                    }
                }
                if let Some(err) = require_string(node_id, node_type, &path, "child_node_id", true)
                {
                    errors.push(NodeConfigIssue::new(
                        format!("nodes.{}.config.fork_paths[{}]", node_id, idx),
                        err.message,
                    ));
                }
            }
        }
    }

    if let Some(err) = field_not_in(
        node_id,
        node_type,
        &config,
        "fork_strategy",
        &["serial", "parallel"],
    ) {
        errors.push(err);
    }
    validate_fork_message_inputs(node_id, &config, &mut errors);
    errors
}

/// Field-shape rules for a data-parallel FORK: items expression, caps, and
/// per-item key names. Static `fork_paths` must not appear alongside.
fn validate_dynamic_fork_config(node_id: &str, config: &Value, errors: &mut Vec<NodeConfigIssue>) {
    if let Some(err) = require_string(node_id, "FORK", config, "items", true) {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "items"),
            err.message,
        ));
    }
    if config
        .get("fork_paths")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty())
    {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_paths"),
            format!(
                "FORK node '{}' mixes fork_paths with fork_mode \"dynamic\"; static branches and data-parallel items are mutually exclusive",
                node_id
            ),
        ));
    }
    if let Some(value) = config.get("max_items").filter(|v| !v.is_null()) {
        match value.as_u64() {
            Some(n) if (1..=MAX_DYNAMIC_FORK_ITEMS).contains(&n) => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "max_items"),
                format!(
                    "FORK node '{}' max_items must be an integer between 1 and {}",
                    node_id, MAX_DYNAMIC_FORK_ITEMS
                ),
            )),
        }
    }
    if let Some(value) = config.get("max_parallelism").filter(|v| !v.is_null()) {
        match value.as_u64() {
            Some(n) if (1..=MAX_DYNAMIC_FORK_ITEMS).contains(&n) => {}
            _ => errors.push(NodeConfigIssue::new(
                field_path(node_id, "max_parallelism"),
                format!(
                    "FORK node '{}' max_parallelism must be an integer between 1 and {}",
                    node_id, MAX_DYNAMIC_FORK_ITEMS
                ),
            )),
        }
    }
    let mut keys = Vec::new();
    for field in ["item_key", "index_key"] {
        if let Some(name) = config.get(field).and_then(|v| v.as_str()) {
            if !is_valid_identifier(name) {
                errors.push(NodeConfigIssue::new(
                    field_path(node_id, field),
                    format!(
                        "FORK node '{}' has invalid {} '{}'; must start with a letter or '_' and contain only letters, digits or '_'",
                        node_id, field, name
                    ),
                ));
            } else {
                keys.push(name.to_string());
            }
        }
    }
    if keys.len() == 2 && keys[0] == keys[1] {
        errors.push(NodeConfigIssue::new(
            field_path(node_id, "index_key"),
            format!("FORK node '{}' item_key and index_key must differ", node_id),
        ));
    }
}

fn validate_fork_message_inputs(node_id: &str, config: &Value, errors: &mut Vec<NodeConfigIssue>) {
    let Some(inputs) = config.get("message_inputs") else {
        return;
    };
    match inputs.as_array() {
        None => errors.push(NodeConfigIssue::new(
            field_path(node_id, "message_inputs"),
            format!("FORK node '{}' message_inputs must be an array", node_id),
        )),
        Some(arr) => {
            for (idx, entry) in arr.iter().enumerate() {
                for field in ["source_context_id", "internal_name"] {
                    if let Some(err) = require_string(node_id, "FORK", entry, field, true) {
                        errors.push(NodeConfigIssue::new(
                            format!("nodes.{}.config.message_inputs[{}]", node_id, idx),
                            err.message,
                        ));
                    }
                }
            }
        }
    }
}

pub(crate) fn validate_join_node(
    node_id: &str,
    node_type: &str,
    config: Option<&Value>,
) -> Vec<NodeConfigIssue> {
    let mut errors = Vec::new();
    let Some(config) = config.and_then(|c| c.as_object()) else {
        errors.push(NodeConfigIssue::new(
            node_path(node_id),
            format!("JOIN node '{}' has no config", node_id),
        ));
        return errors;
    };
    let config = Value::Object(config.clone());

    // Explicit pairing for data-parallel fan-out: `fork_id` names the
    // dynamic FORK directly and replaces the static path-id set matching.
    // The two pairing styles are mutually exclusive.
    if config
        .get("fork_id")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        if config
            .get("fork_path_ids")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty())
        {
            errors.push(NodeConfigIssue::new(
                field_path(node_id, "fork_path_ids"),
                format!(
                    "JOIN node '{}' mixes fork_id with fork_path_ids; dynamic pairing and static path matching are mutually exclusive",
                    node_id
                ),
            ));
        }
        if config.get("main_path_id").is_some() {
            errors.push(NodeConfigIssue::new(
                field_path(node_id, "main_path_id"),
                format!(
                    "JOIN node '{}' sets main_path_id with fork_id; the main-path concept only applies to static path matching",
                    node_id
                ),
            ));
        }
        if let Some(threshold) = config.get("threshold").filter(|v| !v.is_null()) {
            if !threshold.as_u64().is_some_and(|n| n >= 1) {
                errors.push(NodeConfigIssue::new(
                    field_path(node_id, "threshold"),
                    format!("JOIN node '{}' threshold must be an integer >= 1", node_id),
                ));
            }
        }
        if let Some(err) = field_not_in(
            node_id,
            node_type,
            &config,
            "join_strategy",
            &["wait_for_all", "wait_for_any", "wait_for_n"],
        ) {
            errors.push(err);
        }
        return errors;
    }

    match config.get("fork_path_ids").and_then(|v| v.as_array()) {
        Some(arr) if arr.is_empty() => errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_path_ids"),
            format!(
                "JOIN node '{}' must define a non-empty fork_path_ids array",
                node_id
            ),
        )),
        None => errors.push(NodeConfigIssue::new(
            field_path(node_id, "fork_path_ids"),
            format!(
                "JOIN node '{}' must define a non-empty fork_path_ids array",
                node_id
            ),
        )),
        Some(arr) => {
            let path_ids: Vec<&str> = arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .collect();
            if path_ids.len() != arr.len() {
                errors.push(NodeConfigIssue::new(
                    field_path(node_id, "fork_path_ids"),
                    format!(
                        "JOIN node '{}' has empty path ids; each entry must be a non-empty string",
                        node_id
                    ),
                ));
            }
            let mut seen = std::collections::HashSet::new();
            for pid in &path_ids {
                if !seen.insert(*pid) {
                    errors.push(NodeConfigIssue::new(
                        field_path(node_id, "fork_path_ids"),
                        format!("JOIN node '{}' has duplicate path id '{}'", node_id, pid),
                    ));
                    break;
                }
                if !is_valid_identifier(pid) {
                    errors.push(NodeConfigIssue::new(
                        field_path(node_id, "fork_path_ids"),
                        format!(
                            "JOIN node '{}' has invalid path id '{}'; must start with a letter or '_' and contain only letters, digits or '_'",
                            node_id, pid
                        ),
                    ));
                    break;
                }
            }
            if let Some(main) = config.get("main_path_id").and_then(|v| v.as_str()) {
                if !path_ids.contains(&main) {
                    errors.push(NodeConfigIssue::new(
                        field_path(node_id, "main_path_id"),
                        format!(
                            "JOIN node '{}' main_path_id '{}' is not in fork_path_ids",
                            node_id, main
                        ),
                    ));
                }
            }
            let strategy = config
                .get("join_strategy")
                .and_then(|v| v.as_str())
                .unwrap_or("wait_for_all");
            if let Some(threshold) = config.get("threshold").filter(|v| !v.is_null()) {
                match threshold.as_u64() {
                    Some(n) if n >= 1 => {
                        if strategy == "wait_for_n" && (n as usize) > path_ids.len() {
                            errors.push(NodeConfigIssue::new(
                                field_path(node_id, "threshold"),
                                format!(
                                    "JOIN node '{}' threshold {} exceeds fork_path_ids count {}; wait_for_n can wait for at most the declared paths",
                                    node_id,
                                    n,
                                    path_ids.len()
                                ),
                            ));
                        }
                    }
                    _ => errors.push(NodeConfigIssue::new(
                        field_path(node_id, "threshold"),
                        format!("JOIN node '{}' threshold must be an integer >= 1", node_id),
                    )),
                }
            }
        }
    }

    if let Some(err) = field_not_in(
        node_id,
        node_type,
        &config,
        "join_strategy",
        &["wait_for_all", "wait_for_any", "wait_for_n"],
    ) {
        errors.push(err);
    }
    errors
}
