use super::runtime::Runtime;

impl Runtime {
    /// The application-facing API context assembled from the runtime's shared
    /// pieces (storage, registries, event bus, LLM gateway, tool registry).
    ///
    /// Built once and cached: the live execution handles inside the context
    /// (`WorkflowApi` / `AgentApi` pause/resume/cancel) must be shared by all
    /// callers.
    fn ensure_api_context(&self) -> &std::sync::Arc<wf_api::ApiContext> {
        self.api_ctx.get_or_init(|| {
            let storage = self.storage_manager.shared_context().expect(
                "storage not configured; set storage type to sqlite or postgres in storage.toml",
            );
            let mut ctx = wf_api::ApiContext::from_runtime_parts(
                storage,
                self.registries.clone(),
                self.event_bus.clone(),
                self.llm_gateway.clone(),
                self.tool_registry.clone(),
                self.metrics.as_ref().map(|m| m.registry().clone()),
            )
            // Same catalog handle that backs gateway pricing: metadata,
            // model-list, and thinking-capability views read the snapshot
            // the pricing path prices from.
            .with_litellm_catalog(self.litellm_catalog.clone());
            // Plugin contributions (node-type / hook / middleware) are injected
            // into the handler resolution chain (builtin → plugin → template
            // fallback) when the plugin engine is enabled.
            #[cfg(feature = "plugins")]
            if let Some(engine) = &self.plugin_engine {
                let manager = engine.contribution_manager().clone();
                ctx = ctx.with_plugin_source(std::sync::Arc::new(
                    crate::plugin_bridge::WfPluginHandlerSource::new(manager.clone()),
                ));
                // Engines built before the plugin engine existed read the
                // middleware port from the process-wide install, so the port
                // is published here rather than threaded through every
                // constructor.
                crate::plugin_bridge::install_middleware_port(manager);
            }
            // Wire the durable event persistence backend; the event
            // persistence bridge restarts over the new layer.
            if let Some(persistence) = self.event_persistence.clone() {
                ctx = ctx.with_persistence(persistence);
            }
            // Wire the durable checkpoint store so execution checkpoints
            // survive restarts (crash recovery).
            ctx = ctx.with_checkpoint_store(self.checkpoint_store.clone());
            // Share the composite callback's agent loop registry so the
            // server execution views observe tool-dispatched executions.
            ctx = ctx.with_agent_loop_registry(self.agent_registry.clone());
            // Share the trigger runtime state registry so API-created
            // checkpoints capture the trigger audit trail.
            ctx = ctx.with_trigger_state_registry(self.trigger_state_registry.clone());
            // Share the execution-context registry so graph resolution
            // pins and the trigger listener read the same frozen sets.
            ctx = ctx.with_execution_contexts(self.execution_contexts.clone());
            // Share the hook handler registry so API-executed agents and
            // workflows fire through the same signal points.
            ctx = ctx.with_hook_handler_registry(self.hook_handler_registry.clone());
            // Share the typed signal bus so host-launched executions share
            // the trigger control plane instead of running signal-free.
            ctx = ctx.with_signal_bus(self.signal_bus.clone());
            // Workspace collaboration is independent from file checkpointing:
            // resolve the workspace root and policy first, then attach the
            // optional checkpoint manager.
            if let Some(root) = &self.workspace_root {
                ctx = ctx.with_primary_workspace(root.clone());
            }
            if let Some(config) = &self.file_checkpoint_config {
                ctx = ctx.with_file_checkpoint_config(config.clone());
            }
            ctx = ctx.with_workspace_collaboration(self.workspace_collaboration.clone());
            ctx = ctx.with_workspace_directories(self.workspace_directories.clone());
            if let Some(manager) = &self.file_checkpoint_manager {
                ctx = ctx.with_file_checkpoint_manager(manager.clone());
            }
            // Attach the shared ACP connection manager so direct prompts
            // and ACP_AGENT nodes resolve the same connections.
            if let Some(manager) = &self.acp_manager {
                ctx = ctx.with_acp_manager(manager.clone());
            }
            if let Some(path) = &self.acp_settings_write_path {
                ctx = ctx.with_acp_settings_write_path(path.clone());
            }
            // Apply the host default tool approval config: when enabled,
            // executions launched through this context route every tool call
            // through the persisted interaction flow (the library default
            // without a handler stays auto-approve).
            ctx = ctx.with_tool_approval(self.tool_approval.clone());
            ctx = ctx.with_prompt_update(self.prompt_update.clone());
            // Apply the resolved limits so executions launched through this
            // context seed node/total budgets from `execution_defaults`.
            ctx = ctx.with_execution_limits(self.limits.clone());
            // Apply the resolved retention policy so typed settings and the
            // cleanup sweep share one bootstrap default.
            ctx = ctx.with_retention(self.retention.clone());
            // Attach the user git domain config when enabled with a repo root.
            if let Some(user_git) = &self.user_git {
                if user_git.enabled {
                    ctx = ctx.with_user_git(user_git.clone());
                }
            }
            // Attach the shared keyword index so hybrid retrieval
            // consumers observe the singleton opened at bootstrap.
            if let Some(keyword) = &self.keyword_index {
                ctx = ctx.with_keyword_index(keyword.as_arc().clone());
            }
            if let Some(handles) = &self.rag_handles {
                ctx = ctx.with_rag_handles(handles.clone());
                // Defaults travel with the handles: previews, nodes and tools
                // must read one policy instead of three built-in fallbacks.
                if let Some(defaults) = &self.rag_defaults {
                    ctx = ctx.with_rag_defaults(defaults.clone());
                }
                let collection = self
                    .rag_defaults
                    .as_ref()
                    .map(|defaults| defaults.collection.clone())
                    .unwrap_or_else(|| "kb".to_string());
                let namespace = self
                    .rag_defaults
                    .as_ref()
                    .map(|defaults| defaults.namespace.clone())
                    .unwrap_or_else(|| "kb".to_string());
                if let Some(node_handles) = ctx.rag_node_handles(collection, namespace) {
                    ctx = ctx.with_rag_node_handlers(node_handles);
                }
            }
            if let Some(service) = &self.rag_source_service {
                ctx = ctx.with_rag_source_service(service.clone());
            }
            // Attach the live code-context service so the diagnostics view
            // reads exactly the instance the tools and fold chains use.
            if let Some(service) = &self.code_context_service {
                ctx = ctx.with_code_context(service.clone());
            }
            // Same instance the bootstrap wrote: diagnostics must report the
            // decision that was actually made, not a second probe.
            ctx = ctx.with_computer_readiness(self.computer_readiness.clone());
            if let Some(driver) = &self.computer_driver {
                ctx = ctx.with_computer_driver(driver.clone());
            }
            ctx = ctx.with_browser_readiness(self.browser_readiness.clone());
            // Same decision the bootstrap recorded for remote tools: an
            // optional backend that degraded stays explainable afterwards.
            ctx = ctx.with_remote_tool_readiness(self.remote_tool_readiness.clone());
            // Same supervisor-published snapshot the plugin bridge writes:
            // plugin backend diagnostics must reflect activation and teardown
            // as they happen, not a bootstrap-time copy.
            ctx = ctx.with_plugin_backends(self.plugin_backend_statuses.clone());
            if let Some(driver) = &self.browser_driver {
                ctx = ctx.with_browser_driver(driver.clone());
            }
            std::sync::Arc::new(ctx)
        })
    }

    pub fn api_context(&self) -> &wf_api::ApiContext {
        self.ensure_api_context().as_ref()
    }

    pub fn api_context_arc(&self) -> std::sync::Arc<wf_api::ApiContext> {
        std::sync::Arc::clone(self.ensure_api_context())
    }
}
