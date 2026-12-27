//! Adapter turning a `wf_resource::resource_assembler::ResourceAssembler` (the
//! declarative resource assembler) into a `wf_plugin::Plugin` so
//! built-in resource assemblers activate through the unified plugin engine.
//!
//! The adapter lives in `wf-runtime` (not `wf-resource`) on purpose:
//! `wf-resource` must stay free of a `wf-plugin` dependency, so the glue
//! between the two systems lives where both crates are visible.
//!
//! Lifecycle mapping (mirrors the direct-install order):
//! - `register_contributions` → `on_before_assemble` → `assemble(config)` →
//!   register the bundle items as declarative contributions →
//!   `on_after_install(bundle)`. Every hook failure fails activation loudly
//!   via `ActivationFailed`, matching the direct-install `Err(String)`
//!   behavior. The contribution bridge then lands them in
//!   `ResourceRegistries` / `ToolRegistry` on activation through the shared
//!   `install_bundle` helper.
//! - `on_deactivate` → `on_before_uninstall` → `on_after_uninstall` (the
//!   bridge has already removed the assembler's resources by then, which
//!   differs from the direct-install order where `on_before_uninstall` runs
//!   before removal; the hook is still invoked so assemblers observe the full
//!   lifecycle). Hook failures fail deactivation via `DeactivationFailed`.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use wf_plugin::{ContributionRegistrar, Plugin, PluginContext, PluginManifest, PluginResult};
use wf_resource::predefined::resource_assembler::builtin_resource_assemblers;
use wf_resource::resource_assembler::ResourceAssembler;

use crate::error::RuntimeResult;

/// Built-in resource assemblers that are always available to the engine.
pub struct ResourceAssemblerAdapter {
    manifest: PluginManifest,
    inner: Arc<dyn ResourceAssembler>,
    config: Value,
}

impl ResourceAssemblerAdapter {
    pub fn new(inner: Arc<dyn ResourceAssembler>, config: Value) -> Self {
        let meta = inner.metadata();
        let manifest = PluginManifest {
            workspace_directories: Vec::new(),
            id: meta.id.clone(),
            version: meta.version,
            name: Some(meta.name),
            description: Some(meta.description),
            plugin_type: None,
            entry_point: format!("builtin://resource-assembler/{}", meta.id),
            versioned_entry_points: Default::default(),
            dependencies: meta
                .dependencies
                .unwrap_or_default()
                .into_iter()
                .map(|d| (d, "*".to_string()))
                .collect(),
            optional_dependencies: Default::default(),
            contributions: vec![
                "workflow".into(),
                "prompt".into(),
                "fragment".into(),
                "agent-template".into(),
                "node-template".into(),
                "trigger".into(),
                "tool-description".into(),
                "tool".into(),
            ],
            config: Some(config.clone()),
            permissions: vec![],
            config_schema: None,
            hooks: None,
            llm_providers: vec![],
            tools: vec![],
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
        };
        Self {
            manifest,
            inner,
            config,
        }
    }
}

#[async_trait]
impl Plugin for ResourceAssemblerAdapter {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn register_contributions(
        &self,
        registrar: &mut dyn ContributionRegistrar,
    ) -> PluginResult<()> {
        self.inner.on_before_assemble(&self.config).map_err(|e| {
            wf_plugin::PluginError::ActivationFailed(format!(
                "resource assembler '{}' on_before_assemble failed: {e}",
                self.manifest.id,
            ))
        })?;
        let bundle = self.inner.assemble(&self.config).map_err(|e| {
            wf_plugin::PluginError::ActivationFailed(format!(
                "resource assembler '{}' assemble failed: {e}",
                self.manifest.id,
            ))
        })?;

        for wf in &bundle.workflows {
            registrar.register_workflow(&wf.id, wf.clone())?;
        }
        for t in &bundle.prompts {
            registrar.register_prompt(&t.id, t.clone())?;
        }
        for f in &bundle.fragments {
            registrar.register_fragment(&f.id, f.clone())?;
        }
        for a in &bundle.agent_templates {
            registrar.register_agent_template(&a.id, a.clone())?;
        }
        for n in &bundle.node_templates {
            registrar.register_node_template(&n.id, n.clone())?;
        }
        for t in &bundle.triggers {
            registrar.register_trigger(&t.name, t.clone())?;
        }
        for d in &bundle.tool_descriptions {
            registrar.register_tool_description(&d.id, d.clone())?;
        }
        for tool in &bundle.tools {
            registrar.register_tool(&tool.id, tool.clone())?;
        }

        self.inner.on_after_install(&bundle).map_err(|e| {
            wf_plugin::PluginError::ActivationFailed(format!(
                "resource assembler '{}' on_after_install failed: {e}",
                self.manifest.id,
            ))
        })?;
        Ok(())
    }

    async fn on_activate(&self, _ctx: &PluginContext) -> PluginResult<()> {
        // Resource landing happens through the contribution bridge
        // (`WfPluginBridge::sync_all`) right after `register_contributions`.
        Ok(())
    }

    async fn on_deactivate(&self, _ctx: &PluginContext) -> PluginResult<()> {
        self.inner.on_before_uninstall().map_err(|e| {
            wf_plugin::PluginError::DeactivationFailed(format!(
                "resource assembler '{}' on_before_uninstall failed: {e}",
                self.manifest.id,
            ))
        })?;
        self.inner.on_after_uninstall().map_err(|e| {
            wf_plugin::PluginError::DeactivationFailed(format!(
                "resource assembler '{}' on_after_uninstall failed: {e}",
                self.manifest.id,
            ))
        })?;
        Ok(())
    }
}

/// Register all built-in resource assemblers on the plugin engine and activate
/// the ones requested by `RegisterOptions::resource_assembler_activation`.
pub async fn activate_builtin_resource_assemblers_via_engine(
    engine: &wf_plugin::PluginEngine,
    opts: &wf_resource::registry::RegisterOptions,
) -> RuntimeResult<()> {
    for assembler in builtin_resource_assemblers() {
        let meta = assembler.metadata();
        let config = opts
            .resource_assembler_activation
            .iter()
            .find(|sa| sa.id == meta.id)
            .map(|sa| sa.config.clone())
            .unwrap_or(Value::Null);
        let adapter = ResourceAssemblerAdapter::new(Arc::from(assembler), config);
        engine
            .register_plugin(adapter.manifest().clone(), Arc::new(adapter))
            .map_err(|e| {
                crate::error::RuntimeError::Config(format!(
                    "failed to register built-in resource assembler '{}': {e}",
                    meta.id
                ))
            })?;
    }

    for sa in &opts.resource_assembler_activation {
        if !engine.registry().has(&sa.id) {
            tracing::warn!(
                "resource_assembler_activation references unknown assembler '{}'",
                sa.id
            );
            continue;
        }
        engine.activate(&sa.id).await.map_err(|e| {
            crate::error::RuntimeError::Config(format!(
                "failed to activate built-in resource assembler '{}': {e}",
                sa.id
            ))
        })?;
    }

    Ok(())
}
