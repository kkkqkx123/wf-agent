//! Scaffolded native plugin: one echo tool executor.

use serde_json::{json, Value};
use wf_plugin_sdk::{
    export_plugin, NativeRegistrar, PluginError, PluginManifest, PluginPermission, PluginResult,
    PluginType, WfNativePlugin,
};

pub struct EchoPlugin;

impl WfNativePlugin for EchoPlugin {
    fn new() -> Self {
        Self
    }

    fn manifest() -> PluginManifest {
        PluginManifest {
            workspace_directories: Vec::new(),
            id: "{{PLUGIN_ID}}".into(),
            version: "0.1.0".into(),
            name: None,
            description: None,
            plugin_type: Some(PluginType::Native),
            entry_point: "{{SNAKE_ID}}.so".into(),
            versioned_entry_points: Default::default(),
            dependencies: Default::default(),
            optional_dependencies: Default::default(),
            contributions: vec![],
            permissions: vec![PluginPermission::Tool],
            config_schema: None,
            config: None,
            hooks: None,
            llm_providers: vec![],
            tools: vec![json!({
                "id": "echo",
                "name": "echo",
                "description": "Echo tool arguments back to the caller",
                "tool_type": "stateless",
            })],
            tool_descriptions: vec![],
            cli_commands: vec![],
            completion_sources: vec![],
            setting_fields: vec![],
            tool_summaries: vec![],
            markdown_rules: vec![],
            ui_slots: vec![],
            integration_backends: vec![],
            wasm: None,
            lua: None,
        }
    }

    fn dispatch(&self, kind: &str, name: &str, input: &Value) -> PluginResult<Value> {
        match (kind, name) {
            ("tool", "echo") => Ok(json!({ "result": { "echo": input } })),
            _ => Err(PluginError::NativeError(format!(
                "unknown handler '{kind}/{name}'"
            ))),
        }
    }

    fn register(registrar: &NativeRegistrar) {
        registrar.register_tool_type("echo");
    }
}

export_plugin!(EchoPlugin);
