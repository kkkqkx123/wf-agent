//! Minimal native integration-backend demo: one endpoint backend plus
//! one paired tool and executor. Host wiring is described in
//! `docs/infra/plugin/integration-backends.md`.

use serde_json::{json, Value};
use wf_plugin_sdk::{
    export_plugin, NativeRegistrar, PluginError, PluginIntegrationBackend,
    PluginIntegrationTransport, PluginManifest, PluginResult, PluginType, WfNativePlugin,
};

pub struct IntegrationBackendDemo;

impl IntegrationBackendDemo {
    fn backend() -> PluginIntegrationBackend {
        PluginIntegrationBackend {
            name: "demo-tickets".into(),
            description: Some("Demo ticket tracker".into()),
            transport: PluginIntegrationTransport::Endpoint {
                url: "https://tickets.example.com".into(),
            },
            tool_prefix: "tickets_".into(),
            allowed_tools: vec!["tickets_lookup".to_string()],
            timeout_ms: 5_000,
            risk_level: Some("read_only".into()),
        }
    }

    fn tool_json() -> Value {
        json!({
            "id": "tickets_lookup",
            "name": "tickets_lookup",
            "description": "Look up a demo ticket by id",
            "tool_type": "stateless",
            "parameters": {"type": "object"},
        })
    }
}

impl WfNativePlugin for IntegrationBackendDemo {
    fn new() -> Self {
        Self
    }

    fn manifest() -> PluginManifest {
        PluginManifest {
            workspace_directories: Vec::new(),
            id: "integration-backend-demo".into(),
            version: "1.0.0".into(),
            name: None,
            description: None,
            plugin_type: Some(PluginType::Native),
            entry_point: "integration_backend_demo.so".into(),
            versioned_entry_points: Default::default(),
            dependencies: Default::default(),
            optional_dependencies: Default::default(),
            contributions: vec![],
            permissions: vec![
                wf_plugin_sdk::PluginPermission::Integration,
                wf_plugin_sdk::PluginPermission::Tool,
            ],
            config_schema: None,
            config: None,
            hooks: None,
            llm_providers: vec![],
            tools: vec![Self::tool_json()],
            tool_descriptions: vec![],
            cli_commands: vec![],
            completion_sources: vec![],
            setting_fields: vec![],
            tool_summaries: vec![],
            markdown_rules: vec![],
            ui_slots: vec![],
            integration_backends: vec![Self::backend()],
            wasm: None,
            lua: None,
        }
    }

    fn dispatch(&self, kind: &str, name: &str, input: &Value) -> PluginResult<Value> {
        match (kind, name) {
            ("tool-type", "demo_tickets") => Ok(json!({"echo": input})),
            _ => Err(PluginError::NativeError(format!(
                "unknown handler '{kind}/{name}'"
            ))),
        }
    }

    fn register(registrar: &NativeRegistrar) {
        registrar.register_integration_backend(&Self::backend());
        registrar.register_tool_type("demo_tickets");
    }
}

export_plugin!(IntegrationBackendDemo);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_descriptor_validates() {
        let backend = IntegrationBackendDemo::backend();
        backend.validate().expect("backend validates");
        assert_eq!(backend.effective_prefix(), "tickets_");
        assert!(backend.is_tool_in_scope("tickets_lookup"));
    }

    #[test]
    fn manifest_declares_permission_and_tool() {
        let manifest = IntegrationBackendDemo::manifest();
        assert!(manifest
            .permissions
            .contains(&wf_plugin_sdk::PluginPermission::Integration));
        assert_eq!(manifest.tools.len(), 1);
        assert_eq!(manifest.tools[0]["id"], "tickets_lookup");
    }

    #[test]
    fn executor_echoes_arguments() {
        let plugin = IntegrationBackendDemo;
        let out = plugin
            .dispatch("tool-type", "demo_tickets", &json!({"ticket": "T-1"}))
            .expect("dispatch");
        assert_eq!(out, json!({"echo": {"ticket": "T-1"}}));
    }

    #[test]
    fn unknown_handler_fails() {
        let plugin = IntegrationBackendDemo;
        assert!(plugin.dispatch("tool-type", "nope", &json!({})).is_err());
    }

    #[test]
    fn registrar_records_backend_and_executor() {
        let registrar = NativeRegistrar::new();
        IntegrationBackendDemo::register(&registrar);
        let recorded = registrar.recorded();
        assert!(recorded
            .iter()
            .any(|r| r.kind == "integration-backend" && r.first.contains("demo-tickets")));
        assert!(recorded
            .iter()
            .any(|r| r.kind == "tool-type" && r.first == "demo_tickets"));
    }
}
