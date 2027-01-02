//! Manifest contract moved to `wf-plugin-sdk`; this module re-exports it so
//! existing `wf_plugin::manifest` / `wf_plugin::PluginManifest` paths stay
//! valid. It also owns the manifest-derived helpers that every backend
//! shares, so backend-agnostic code never has to reach into a backend
//! module for them.

pub use wf_plugin_sdk::manifest::{
    LuaConfig, PluginLlmProviderDefinition, PluginManifest, PluginModelDiscovery, PluginModelInfo,
    PluginPermission, PluginType, WasmConfig,
};

/// Single predicate for plugin version validity shared by admission and
/// dependency resolution.
pub fn is_valid_plugin_version(version: &str) -> bool {
    semver::Version::parse(version).is_ok()
}

/// Every artifact path a plugin may load: the default entry plus every
/// versioned entry, in manifest order and without duplicates.
///
/// Backend-agnostic on purpose: signature verification covers every
/// candidate artifact of a multi-version plugin, and the package manager
/// verifies artifacts of all backends. Lives here rather than in a backend
/// module so those paths stay reachable in builds that compile out a
/// backend.
pub fn all_entry_points(manifest: &PluginManifest) -> Vec<String> {
    let mut entries = vec![manifest.entry_point.clone()];
    for entry in manifest.versioned_entry_points.values() {
        if !entries.contains(entry) {
            entries.push(entry.clone());
        }
    }
    entries
}

/// Register manifest-declared `tools` / `tool_descriptions` into the
/// contribution manager. Entries are `Tool` / `ToolDescriptionData` JSON;
/// malformed entries fail loudly. Called by every backend after guest
/// declarations so manifest and guest surfaces share one registry path.
///
/// A REST tool is additionally checked here rather than at call time: the
/// executor tolerates a missing or malformed config by falling back to an
/// empty one, which turns a configuration mistake into a runtime surprise.
pub fn register_manifest_tools(
    manifest: &PluginManifest,
    registrar: &mut dyn crate::contributions::registrar::ContributionRegistrar,
) -> crate::error::PluginResult<()> {
    for raw in &manifest.tools {
        let tool: wf_types::tool::Tool = serde_json::from_value(raw.clone()).map_err(|e| {
            crate::error::PluginError::InvalidContribution {
                plugin_id: manifest.id.clone(),
                message: format!("invalid manifest tool JSON: {e}"),
            }
        })?;
        validate_declared_tool(&manifest.id, &manifest.permissions, &tool)?;
        let id = tool.id.clone();
        registrar.register_tool(&id, tool)?;
    }
    for raw in &manifest.tool_descriptions {
        let description: wf_types::tool_description::ToolDescriptionData =
            serde_json::from_value(raw.clone()).map_err(|e| {
                crate::error::PluginError::InvalidContribution {
                    plugin_id: manifest.id.clone(),
                    message: format!("invalid manifest tool-description JSON: {e}"),
                }
            })?;
        let id = description.id.clone();
        registrar.register_tool_description(&id, description)?;
    }
    Ok(())
}

/// Longest per-call timeout a manifest-declared REST tool may request. The
/// executor default is a minute; ten minutes is the ceiling past which a tool
/// call stops being a call and starts being a stuck execution.
pub const REST_MAX_TIMEOUT_MS: u64 = wf_types::tool::REST_MAX_TIMEOUT_MS;

/// Highest retry count a manifest-declared REST tool may request.
pub const REST_MAX_RETRIES: u32 = wf_types::tool::REST_MAX_RETRIES;

/// Admission checks for one declared tool. Manifest tools and guest-declared
/// tools (Lua/Wasm) share this validator so the host-issued REST channel is
/// gated by the same `network` permission and bounds everywhere. Only REST
/// tools need checks: every other tool type either runs in the sandbox or
/// never leaves the process.
pub(crate) fn validate_declared_tool(
    plugin_id: &str,
    permissions: &[PluginPermission],
    tool: &wf_types::tool::Tool,
) -> crate::error::PluginResult<()> {
    if tool.tool_type != wf_types::tool::ToolType::Rest {
        return Ok(());
    }
    if !permissions.contains(&PluginPermission::Network) {
        return Err(invalid(
            plugin_id,
            format!(
                "rest tool '{}' needs the `network` permission: the host issues the request, so the right to reach out must be declared",
                tool.id
            ),
        ));
    }
    let Some(config) = tool.config.as_ref() else {
        return Err(invalid(
            plugin_id,
            format!(
                "rest tool '{}' has no config block; a base_url is required",
                tool.id
            ),
        ));
    };
    let parsed: wf_types::tool::RestToolConfig =
        serde_json::from_value(config.clone()).map_err(|error| {
            invalid(
                plugin_id,
                format!("rest tool '{}' has an invalid config: {error}", tool.id),
            )
        })?;
    let Some(base_url) = parsed
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return Err(invalid(
            plugin_id,
            format!("rest tool '{}' has no base_url", tool.id),
        ));
    };
    if let Some(reason) = wf_types::tool::rest_base_url_problem(base_url) {
        return Err(invalid(
            plugin_id,
            format!(
                "rest tool '{}' base_url '{base_url}' is rejected: {reason}",
                tool.id
            ),
        ));
    }
    if parsed
        .timeout
        .is_some_and(|timeout| timeout > REST_MAX_TIMEOUT_MS)
    {
        return Err(invalid(
            plugin_id,
            format!(
                "rest tool '{}' timeout exceeds the {REST_MAX_TIMEOUT_MS} ms ceiling",
                tool.id
            ),
        ));
    }
    if parsed
        .max_retries
        .is_some_and(|retries| retries > REST_MAX_RETRIES)
    {
        return Err(invalid(
            plugin_id,
            format!(
                "rest tool '{}' max_retries exceeds the {REST_MAX_RETRIES} ceiling",
                tool.id
            ),
        ));
    }
    Ok(())
}

fn invalid(plugin_id: &str, message: String) -> crate::error::PluginError {
    crate::error::PluginError::InvalidContribution {
        plugin_id: plugin_id.to_owned(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with(permissions: &[&str], tool: serde_json::Value) -> PluginManifest {
        serde_json::from_value(serde_json::json!({
            "id": "demo.rest",
            "version": "0.1.0",
            "name": "demo",
            "entry_point": "plugin.lua",
            "plugin_type": "lua",
            "permissions": permissions,
            "tools": [tool],
        }))
        .expect("manifest deserializes")
    }

    fn rest_tool(config: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "id": "demo_rest",
            "name": "demo_rest",
            "description": "calls a demo API",
            "tool_type": "rest",
            "config": config,
        })
    }

    fn problem(permissions: &[&str], tool: serde_json::Value) -> String {
        let manifest = manifest_with(permissions, tool.clone());
        let parsed: wf_types::tool::Tool = serde_json::from_value(tool).expect("tool deserializes");
        match validate_declared_tool(&manifest.id, &manifest.permissions, &parsed) {
            Ok(()) => String::new(),
            Err(crate::error::PluginError::InvalidContribution { message, .. }) => message,
            Err(other) => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn rest_tool_without_network_permission_is_rejected() {
        let message = problem(
            &[],
            rest_tool(serde_json::json!({ "base_url": "https://api.example.com" })),
        );
        assert!(message.contains("network"), "unexpected message: {message}");
    }

    #[test]
    fn rest_tool_without_config_is_rejected() {
        let manifest = manifest_with(&["network"], rest_tool(serde_json::json!(null)));
        let tool: wf_types::tool::Tool = serde_json::from_value(serde_json::json!({
            "id": "demo_rest",
            "name": "demo_rest",
            "description": "calls a demo API",
            "tool_type": "rest",
        }))
        .expect("tool deserializes");
        let message = match validate_declared_tool(&manifest.id, &manifest.permissions, &tool) {
            Err(crate::error::PluginError::InvalidContribution { message, .. }) => message,
            other => panic!("expected rejection, got {other:?}"),
        };
        assert!(message.contains("config"), "unexpected message: {message}");
    }

    #[test]
    fn plaintext_base_url_is_rejected() {
        let message = problem(
            &["network"],
            rest_tool(serde_json::json!({ "base_url": "http://api.example.com" })),
        );
        assert!(message.contains("https"), "unexpected message: {message}");
    }

    #[test]
    fn private_base_url_is_rejected() {
        let message = problem(
            &["network"],
            rest_tool(serde_json::json!({ "base_url": "https://169.254.169.254/latest" })),
        );
        assert!(
            message.contains("loopback"),
            "unexpected message: {message}"
        );
    }

    #[test]
    fn oversized_timeout_and_retries_are_rejected() {
        let timeout = problem(
            &["network"],
            rest_tool(serde_json::json!({
                "base_url": "https://api.example.com",
                "timeout": REST_MAX_TIMEOUT_MS + 1,
            })),
        );
        assert!(timeout.contains("timeout"), "unexpected message: {timeout}");
        let retries = problem(
            &["network"],
            rest_tool(serde_json::json!({
                "base_url": "https://api.example.com",
                "max_retries": REST_MAX_RETRIES + 1,
            })),
        );
        assert!(
            retries.contains("max_retries"),
            "unexpected message: {retries}"
        );
    }

    #[test]
    fn a_well_formed_rest_tool_passes() {
        let message = problem(
            &["network"],
            rest_tool(serde_json::json!({
                "base_url": "https://api.example.com/v1",
                "timeout": 30_000,
                "max_retries": 2,
            })),
        );
        assert!(message.is_empty(), "unexpected rejection: {message}");
    }

    #[test]
    fn non_rest_tools_are_not_checked() {
        let message = problem(
            &[],
            serde_json::json!({
                "id": "demo_stateful",
                "name": "demo_stateful",
                "description": "does nothing",
                "tool_type": "stateful",
            }),
        );
        assert!(message.is_empty(), "unexpected rejection: {message}");
    }
}
