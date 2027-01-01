use std::sync::Arc;

use tracing::{info, warn};

use wf_core::event::EventBus;
use wf_core::internal_signal::InternalSignalBus;
use wf_core::registry::{MutableRegistry, Registry};
use wf_execution_shared::hooks::HookHandlerRegistry;
use wf_resource::registry::ResourceRegistries;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::backend::StorageBackend;
use wf_storage::domain::indexes::EntityIndexes;
#[cfg(feature = "file-checkpoint")]
use wf_types::config::file_checkpoint::FileCheckpointConfig;
use wf_types::config::storage::StorageType;

use crate::error::RuntimeResult;
use crate::lifecycle::shutdown_channel;
use crate::logger::init_tracing;
use crate::mode::detect_all;
use crate::storage_manager::StorageManager;
use crate::trigger_listener::{
    ScheduleCursorStore, ScheduleStateStore, StorageScheduleStateStore, TriggerExecutionRecorder,
};

use super::acp::init_acp;
use super::code_context::resolve_code_context_service;
use super::config::{
    load_infra_file_layer, resolve_infra_config, resolve_log_config, InfraSourceConfig,
    RuntimeConfig,
};
#[cfg(feature = "file-checkpoint")]
use super::file_checkpoint::init_file_checkpoint_stack;
use super::llm::{
    create_auth_registry, create_llm_gateway, refresh_catalog_at_startup, register_llm_config,
    spawn_catalog_refresh,
};
#[cfg(feature = "lsp")]
use super::lsp::init_lsp;
#[cfg(feature = "mcp")]
use super::mcp::init_mcp;
use super::metrics::init_metrics_context;
use super::network::{
    build_network_domain_policy, build_web_fetch_backend, build_web_search_backend,
};
use super::phase::{AssemblyLedger, BootstrapPhase};
#[cfg(feature = "plugins")]
use super::plugin::init_plugins;
use super::plugin::init_plugins_and_resources;
use super::runtime::Runtime;
use super::storage::{init_event_persistence, postgres_connection_string, storage_db_path};
use super::tool_registry::{
    hydrate_tool_registry_from_storage, init_tool_registry_with_mcp, WebToolSetup,
};
use super::trigger::{assemble_trigger_subsystem, TriggerSubsystemDeps};

impl Runtime {
    /// Bootstrap from fully programmatic values (no file layer).
    pub async fn bootstrap(config: RuntimeConfig) -> RuntimeResult<Self> {
        Self::bootstrap_inner(config, None).await
    }

    /// Bootstrap with a file-layer source: user dotfiles plus the
    /// infrastructure preset fill the values the caller left at defaults.
    /// Programmatic values always win over the file layer.
    pub async fn bootstrap_with_source(
        config: RuntimeConfig,
        source: InfraSourceConfig,
    ) -> RuntimeResult<Self> {
        Self::bootstrap_inner(config, Some(source)).await
    }

    async fn bootstrap_inner(
        mut config: RuntimeConfig,
        source: Option<InfraSourceConfig>,
    ) -> RuntimeResult<Self> {
        let mut assembly_ledger = AssemblyLedger::new();
        // Stage 1: mode detection and logging. The host dotfile layer is read
        // before installation so its level is part of the final filter; its
        // diagnostics are emitted once logging is live.
        let mode_info = detect_all(config.mode_override);
        let loaded_layer = source.as_ref().map(load_infra_file_layer);
        config = resolve_log_config(
            config,
            loaded_layer.as_ref().map(|load| &load.config),
            &mode_info,
        )?;
        let _guard = init_tracing(&config.log_config)?;
        if let Some(load) = &loaded_layer {
            for warning in &load.warnings {
                warn!(error = %warning, "user config layer load failed");
            }
        }

        info!("Bootstrapping runtime in {:?} mode", mode_info.mode);

        // Stage 2: configuration resolution. The orchestrator-assembled
        // infrastructure preset and the skill settings chain fill storage /
        // metrics / sandbox / presets / tools / file_checkpoint from disk;
        // values the caller already set keep their higher priority.
        let config_metrics = std::sync::Arc::new(wf_metrics::ConfigMetricsCollector::new(
            wf_metrics::CollectorConfig::default(),
        ));
        let loaded_layer = loaded_layer.map(|load| load.config);
        if let (Some(infra), Some(file_layer)) = (source, loaded_layer) {
            config =
                resolve_infra_config(config, &infra, file_layer, Some(&config_metrics)).await?;
        }
        assembly_ledger.mark_complete(BootstrapPhase::Foundation);

        // Stage 2 (continued): durable event persistence and storage backends.
        // Durable event persistence backend: engine events published
        // on the shared bus are buffered and flushed to the same backend as
        // the runtime storage, so history survives restarts. `None` (memory
        // storage, or a failed open) keeps events in memory only.
        let event_persistence = init_event_persistence(&config.storage).await;

        // Keyword index placement resolves before the storage config moves
        // into the manager; the blocking open runs after storage init.
        let keyword_location =
            wf_api::rag::resolve_keyword_location(&config.storage, &config.keyword);
        let keyword_selection = wf_api::rag::resolve_keyword_tokenizer(&config.keyword);
        if keyword_selection.tokenizer == wf_types::config::keyword::KeywordTokenizer::Mixed {
            tracing::info!("keyword mixed tokenizer enabled");
        }
        if let Some(name) = keyword_selection.analyzer_name.as_deref() {
            tracing::info!(analyzer = %name, "keyword custom analyzer selected");
        }
        config
            .vector
            .validate()
            .map_err(crate::error::RuntimeError::Config)?;
        config
            .embedding
            .validate()
            .map_err(crate::error::RuntimeError::Config)?;
        let vector_location = wf_api::rag::resolve_vector_location(&config.storage, &config.vector);
        let vector_store = wf_api::rag::open_vector_store(&vector_location)
            .await
            .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?;

        let source_indexes = EntityIndexes::new(&["collection", "namespace", "source"], &[], None);
        let source_backend = match config.storage.storage_type {
            StorageType::Memory => StorageBackend::new_memory(),
            StorageType::Sqlite => StorageBackend::new_sqlite(
                &storage_db_path(&config.storage).to_string_lossy(),
                "rag_source",
                source_indexes,
            )
            .await
            .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?,
            StorageType::Postgres => {
                let postgres = config.storage.postgres.as_ref().ok_or_else(|| {
                    crate::error::RuntimeError::Config(
                        "postgres storage config is missing".to_string(),
                    )
                })?;
                StorageBackend::new_postgres(
                    &postgres_connection_string(postgres),
                    "rag_source",
                    source_indexes,
                )
                .await
                .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?
            }
        };
        let source_store: Arc<dyn wf_api::rag_source::RagSourceStateStore> = Arc::new(
            wf_api::rag_source::StorageRagSourceStateStore::new(Arc::new(source_backend)),
        );

        let cache = wf_storage::decorator::CacheConfig {
            max_capacity: config.entity_cache_capacity.unwrap_or(1000),
            ttl_seconds: config.entity_cache_ttl_secs.unwrap_or(300),
        };
        let mut storage_manager = StorageManager::new(config.storage).with_cache_config(cache);
        storage_manager.initialize().await?;

        // One extension registry per host scope; plugin contributions and
        // every retrieval handle share this instance instead of process state.
        let retrieval_extensions = Arc::new(wf_rag::RetrievalExtensions::new());

        // Keyword index singleton: embedded and file branches open on a
        // blocking thread pool while the remote branch probes health and
        // version asynchronously. An open failure fails bootstrap fast;
        // only explicit disabling yields an empty slot.
        let keyword_index = wf_api::rag::open_keyword_index_async_with(
            &keyword_location,
            &keyword_selection,
            Arc::clone(&retrieval_extensions),
        )
        .await
        .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?;

        // Durable checkpoint store backend: reuse the checkpoint table of the
        // shared storage context so execution checkpoints survive restarts
        // without opening a second pool on the same file/table.
        let checkpoint_store = Arc::new(
            storage_manager
                .shared_context()
                .expect("storage initialized")
                .checkpoint
                .store()
                .clone(),
        );

        let registries = Arc::new(ResourceRegistries::new());
        assembly_ledger.mark_complete(BootstrapPhase::Storage);

        // Stage 3: foundation pieces. Skills, MCP, the shared event/signal
        // buses and the hook registry are created before the tool registry
        // and executors that consume them.
        let skill_loader = Arc::new(wf_tools::SkillLoader::new(config.skills));
        let skill_count = skill_loader.list_skills().len();
        if skill_count > 0 {
            info!("Skill registry initialized: {} skills", skill_count);
        }

        // MCP: load merged settings (global + project), register servers and
        // connect eager/keep-alive ones. Lazy servers connect on first use.
        #[cfg(feature = "mcp")]
        let mcp_manager = init_mcp(&config.mcp).await;
        #[cfg(feature = "mcp")]
        if let Some(manager) = &mcp_manager {
            info!(
                "MCP manager initialized: {} servers registered",
                manager.registry().list().len()
            );
        }
        #[cfg(not(feature = "mcp"))]
        let mcp_manager = None;

        // ACP external agents: load merged settings (global + project) and
        // register entries; lazy agents connect on first use.
        let acp_manager = init_acp(&config.acp).await;
        let acp_settings_write_path = wf_config::acp::acp_write_path(
            config.acp.settings_dir.as_deref(),
            config.acp.project_root.as_deref(),
        );
        if let Some(manager) = &acp_manager {
            info!(
                "ACP manager initialized: {} agents registered",
                manager.list_agent_ids().len()
            );
        }

        // Shared event bus: shell event bridge depends on it, so it is
        // created before the tool registry. The LSP manager receives
        // it (plus its settings dir and reaper) once the runtime
        // struct exists, below.
        let event_bus = Arc::new(EventBus::new(config.event_bus_capacity.unwrap_or(1024)));
        // Shared typed signal bus: internal workflow/agent control signals
        // (stop/pause/resume/skip, async results) replace the `__`-prefixed
        // variable protocol. Created beside the event bus so trigger actions
        // and coordinators share one instance.
        let signal_bus = Arc::new(InternalSignalBus::new());

        // Shared hook handler registry: hook points and engine signals
        // (context compression) fire through it. The builtin compression
        // handler is registered once the execution write-back registry and
        // the trigger shutdown token exist (below).
        let hook_handler_registry = Arc::new(HookHandlerRegistry::new());
        // Bound every handler notification: handlers that declare no
        // budget run under the configured default (merged limits always
        // carry one), so no handler can pin an engine step indefinitely.
        if let Some(timeout_ms) = config
            .limits
            .hooks
            .as_ref()
            .and_then(|hooks| hooks.default_timeout_ms)
        {
            hook_handler_registry.set_default_timeout_ms(timeout_ms);
        }
        assembly_ledger.mark_complete(BootstrapPhase::Services);

        // Stage 4: execution pieces. The sandbox runtime compiles first so
        // configuration errors surface at bootstrap, not at script
        // execution; the tool registry, LLM gateway, plugins and persisted
        // templates build on top in dependency order.
        // Shared sandbox runtime: compile the global config (profiles +
        // routing rules) up front so configuration errors surface at
        // bootstrap, not at script execution. Created before the tool
        // registry so its default policy can harden every external command
        // (shell tool, CLI executors) through the shared execution gateway.
        let sandbox_runtime = Arc::new(match &config.sandbox {
            Some(global) => wf_sandbox::SandboxRuntime::with_global_config(global.clone())
                .map_err(|e| {
                    crate::error::RuntimeError::Config(format!(
                        "Invalid sandbox global config: {e}"
                    ))
                })?,
            None => wf_sandbox::SandboxRuntime::new(),
        });
        if let Some(global) = &config.sandbox {
            // Process-level visibility for escape hatches in the assembled
            // configuration (Disabled modes); enforcement itself is
            // unchanged by the warning.
            wf_sandbox::warn_sandbox_escape_hatches(global);
            info!(
                "Sandbox runtime initialized: {} profiles, {} routing rules",
                global.profiles.len(),
                global.rules.len()
            );
        }

        let mut shell_config = config.shell.clone();
        // Code-context transport resolves before the tool registry builds:
        // managed mode starts the supervised process here so the registry
        // handlers and retrieval tools observe the live endpoint and health.
        let (code_context, code_context_sidecar) = resolve_code_context_service(
            config.tools.code_context.clone(),
            config.mcp.project_root.as_deref(),
        )
        .await;
        // The agent registry and metrics are created before tool backends so
        // backend attempts can be recorded through the shared collector.
        let agent_registry = std::sync::Arc::new(wf_agent::registry::AgentLoopRegistry::new());
        let gate_stats = agent_registry.gate_stats();
        info!(
            "Agent capacity gate at startup: max_concurrent={}, active={}, available={}",
            gate_stats.max_concurrent, gate_stats.active_count, gate_stats.available_permits
        );
        let metrics = init_metrics_context(
            &config.metrics,
            &storage_manager,
            &event_bus,
            &agent_registry,
            Some(config_metrics),
        )
        .await?;
        let tool_metrics = metrics.as_ref().map(|metrics| metrics.registry().tool());

        // Auth surfaces are available before tool registration because proxy
        // credentials for every search backend are resolved at bootstrap.
        let auth_registry =
            create_auth_registry(&config.llm.auth, config.mcp.project_root.as_deref())?;
        let domain_policy = build_network_domain_policy(&config.tool_approval);
        let search_domain_policy = domain_policy.denied_only();
        let network_default = wf_config::processor::network::NetworkConfig::default();
        let web_search_max_results = config
            .tools
            .network
            .as_ref()
            .map_or(network_default.web_search.max_results, |network| {
                network.web_search.max_results
            });
        let web_search_backend = build_web_search_backend(
            config.tools.network.as_ref(),
            Some(&auth_registry),
            &registries,
            &search_domain_policy,
            tool_metrics.clone(),
        )
        .await?;
        let web_fetch_backend: Arc<dyn wf_tools::WebFetchBackend> = Arc::new(
            build_web_fetch_backend(
                config.tools.network.as_ref(),
                Some(&auth_registry),
                &domain_policy,
                registries.fetch(),
                tool_metrics.clone(),
            )
            .await?,
        );
        let rag_settings = wf_api::RagCapabilitySettings::from_config(&config.rag);
        let embedder = if config.embedding.enabled {
            // Resolve `profile_ref` against the llm domain before opening the
            // provider. Explicit inline fields win; the profile only fills what
            // is unset, so existing configurations are unaffected.
            let profile = config
                .embedding
                .profile_ref
                .as_deref()
                .and_then(|id| config.llm.profiles.iter().find(|p| p.id == id));
            let resolved = config
                .embedding
                .resolve_with_profile(profile)
                .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?;
            Some(
                wf_api::rag::open_embedding_provider(&resolved)
                    .map_err(|err| crate::error::RuntimeError::Config(err.to_string()))?,
            )
        } else {
            None
        };
        // One switch drives every retrieval surface. Building handles only
        // when embedding is on used to leave the management routes live while
        // the tools stayed off, producing a knowledge base nothing could
        // query; the master switch now decides both together.
        let mut rag_handles = if config.rag.enabled {
            embedder.map(|provider| {
                wf_api::rag::RagHandles::new(
                    vector_store,
                    provider,
                    keyword_index
                        .as_ref()
                        .map(|index: &wf_api::rag::SharedKeywordIndex| index.as_arc().clone()),
                    retrieval_extensions.clone(),
                )
            })
        } else {
            None
        };
        let rag_defaults = rag_handles
            .as_ref()
            .map(|_| wf_api::rag::RagDefaults::from_settings(&rag_settings));
        let rag_source_service = rag_handles.clone().map(|handles| {
            Arc::new(wf_api::rag_source::RagSourceService::with_builtin_readers(
                handles,
                web_fetch_backend.clone(),
                source_store.clone(),
                rag_settings.index.clone(),
                rag_settings.max_content_chars,
                rag_settings.source_roots.clone(),
            ))
        });
        let rag_capability_state = wf_api::RagCapabilityState::new_store(source_store);

        let tool_registry = init_tool_registry_with_mcp(
            &mut shell_config,
            &sandbox_runtime,
            skill_loader.clone(),
            &mcp_manager,
            &event_bus,
            Some(code_context.clone()),
            WebToolSetup {
                search_backend: web_search_backend,
                fetch_backend: web_fetch_backend.clone(),
                search_max_results: web_search_max_results,
                search_tool: wf_tools::predefined::web::WEB_SEARCH.tool_def(),
            },
        )
        .await?;

        // ACP: share the connection manager with the tool registry and
        // publish the capability-gated tool definition only when wired.
        if let Some(manager) = &acp_manager {
            tool_registry.set_acp_manager(manager.clone());
            tool_registry.register_tool(wf_tools::predefined::external_agent_tool_def());
            tool_registry.register_tool(wf_tools::predefined::external_agent_result_tool_def());
        }

        // Persisted tool definitions are restored before remote wiring so the
        // remote catalogue prune also removes stale `remote_*` snapshots. A
        // later restore would write those entries back after the prune.
        hydrate_tool_registry_from_storage(&tool_registry, &storage_manager).await;

        // Remote tools assemble after the local registry: explicit `remote_*`
        // tools register first, same-name proxy overrides second. A missing
        // or unreachable backend warns and continues with local tools only.
        // The readiness handle is created unconditionally so diagnostics can
        // always tell "no section" from "configured but degraded"; the wiring
        // publishes into it at every decision point below.
        let remote_tool_readiness = wf_integration::new_remote_tool_readiness();
        if let Some(remote_config) = config.tools.remote_tool.clone() {
            if let Err(error) = super::remote_tool::wire_remote_tools(
                &tool_registry,
                remote_config,
                &remote_tool_readiness,
            )
            .await
            {
                warn!(
                    error = %error,
                    "invalid remote-tool config; continuing with local tools only"
                );
            }
        }

        // Computer tools assemble last among the external integrations: they
        // are the only ones whose failure can be fatal on purpose. An enabled
        // and required section that cannot reach its driver fails startup
        // here, because a model that has seen a desktop tool keeps retrying a
        // tool that silently does not exist.
        let computer_readiness = wf_integration::new_readiness();
        let computer_driver = if let Some(computer_config) = config.tools.computer.clone() {
            super::computer::wire_computer_tools(
                &tool_registry,
                computer_config,
                &computer_readiness,
            )
            .await
            .map_err(crate::error::RuntimeError::Config)?
        } else {
            None
        };

        // Browser tools assemble after the computer backend under the same
        // failure contract: an enabled and required section that cannot
        // reach its browser fails startup here, because a model that has
        // seen browser tools keeps retrying tools that do not exist.
        let browser_readiness = wf_integration::new_browser_readiness();
        let browser_driver = if let Some(browser_config) = config.tools.browser.clone() {
            super::browser::wire_browser_tools(&tool_registry, browser_config, &browser_readiness)
                .await
                .map_err(crate::error::RuntimeError::Config)?
        } else {
            None
        };

        if let Some(ref metrics) = metrics {
            tool_registry.set_tool_metrics(metrics.registry().tool());
        }
        assembly_ledger.mark_complete(BootstrapPhase::Tooling);

        // Map local provider ids to LiteLLM provider namespaces so pricing
        // can resolve provider-specific catalog entries instead of only the
        // canonical model-only entry. The mapped resolver keeps custom rules
        // ahead of every catalog entry, so explicit configuration stays
        // authoritative. The same table feeds metadata lookups. The catalog
        // service starts with an empty snapshot; an opt-in startup refresh
        // awaited before profile registration fills it, and periodic or
        // explicit refreshes fill it later without blocking bootstrap.
        let provider_mapping = wf_llm::provider_mapping_for(&config.llm.provider_definitions);
        let catalog_config = config
            .llm
            .catalog_refresh
            .clone()
            .unwrap_or_default()
            .to_catalog_config();
        let litellm_catalog = Arc::new(wf_llm_catalog::LiteLlmCatalogService::new(catalog_config));
        let catalog_pricing: Arc<dyn wf_pricing::PricingResolver> = litellm_catalog.clone();
        let pricing_resolver = wf_pricing::build_mapped_resolver(
            storage_manager.shared_context().as_deref(),
            catalog_pricing,
            provider_mapping.clone(),
        )
        .await;
        // Declarative auth surfaces attach to the gateway before plugin
        // activation: plugin-provided surfaces register on the same registry
        // (fixed startup order, no lazy backfill) and file-layer profiles can
        // reference every surface by id.
        let llm_gateway = create_llm_gateway(
            metrics.as_ref().map(|m| m.registry().as_ref()),
            Some(pricing_resolver),
            Some(auth_registry),
        );

        // Plugin backend statuses are published into this shared snapshot
        // whether or not the plugin feature is compiled in: an empty list
        // simply reports no plugin-declared backends.
        let plugin_backend_statuses = wf_integration::new_plugin_backend_statuses();
        #[cfg(feature = "plugins")]
        let plugin_engine = init_plugins(
            &config.plugins,
            registries.clone(),
            tool_registry.clone(),
            llm_gateway.clone(),
            hook_handler_registry.clone(),
            retrieval_extensions.clone(),
            &plugin_backend_statuses,
        )
        .await?;
        config.resource.apply_custom_source();
        // Resource registration consults the live service state so tools the
        // service cannot serve are never registered for the model.
        let mut resource_options = config.resource.options.clone();
        resource_options.code_context = Some(code_context.clone());
        init_plugins_and_resources(
            &resource_options,
            &registries,
            &tool_registry,
            #[cfg(feature = "plugins")]
            &plugin_engine,
        )
        .await?;

        // Both compression chains are baked from the same effective service
        // so a re-compression pass folds exactly like the first pass; the
        // managed address is decided before the process starts, so a restart
        // never invalidates the baked endpoint. A reconfigure re-bakes through
        // the same helper.
        super::code_context::bake_fold_chains(&registries, &code_context);

        // Compute the trim set after plugins register providers so their
        // `litellm_provider` declarations are included alongside built-ins
        // and the file layer. An enabled startup refresh is awaited here,
        // right before profiles register, so registration-time metadata
        // backfill sees the fetched snapshot.
        let mut catalog_definitions = config.llm.provider_definitions.clone();
        catalog_definitions.extend(llm_gateway.provider_registry().list());
        litellm_catalog.set_trim_namespaces(wf_llm::trim_namespaces_for(&catalog_definitions));
        refresh_catalog_at_startup(&litellm_catalog, config.llm.catalog_refresh.as_ref()).await;

        register_llm_config(&llm_gateway, &litellm_catalog, &config.llm)?;
        spawn_catalog_refresh(litellm_catalog.clone(), config.llm.catalog_refresh.as_ref());

        // Bind the RAG completion port once the gateway and its profiles are
        // ready. Retrieval-only setups stay untouched unless the answer
        // capability is explicitly enabled with a resolved model profile.
        if config.rag.enabled && rag_settings.answer_enabled {
            if let Some(handles) = rag_handles.as_mut() {
                let completion = wf_api::rag_completion::GatewayCompletionLlm::new(
                    llm_gateway.clone(),
                    rag_settings.answer_profile_id.clone(),
                );
                *handles = handles.clone().with_completion(Arc::new(completion));
            }
        }

        // Hydrate persisted agent definitions into the runtime registry so
        // agents created through the API survive restarts. The registry
        // holds composed library views; predefined and plugin-owned entries
        // keep their registry version.
        if let Some(storage_ctx) = storage_manager.shared_context() {
            if let Ok(definitions) = storage_ctx.agent.list(None).await {
                let mut restored = 0usize;
                for definition in definitions {
                    let key = definition.id.to_string();
                    if registries.agent_templates().has(&key) {
                        warn!(
                            agent_id = %key,
                            "persisted agent definition is shadowed by a predefined/plugin registry entry"
                        );
                        continue;
                    }
                    if let Err(e) = registries.register_agent_template(
                        wf_api::template::template_library::library_entry(&registries, &definition),
                    ) {
                        warn!(error = %e, "hydrate persisted agent skipped");
                    } else {
                        restored += 1;
                    }
                }
                if restored > 0 {
                    info!("Restored {} persisted agent(s) from storage", restored);
                }
            }
            // Hydrate persisted node templates into the runtime registry so
            // nodes carrying a template reference resolve their type after
            // restart. Registry-owned predefined and plugin templates keep
            // their own version.
            if let Ok(templates) = storage_ctx.node_template.list(None).await {
                let mut restored = 0usize;
                for template in templates {
                    let key = template.id.to_string();
                    if registries.node_templates().has(&key) {
                        warn!(
                            node_template_id = %key,
                            "persisted node template is shadowed by a predefined/plugin registry entry"
                        );
                        continue;
                    }
                    let restored_template = wf_types::workflow::node_template::NodeTemplate {
                        id: key.clone(),
                        name: template.name,
                        description: template.description.unwrap_or_default(),
                        node_type: template.node_type,
                        default_config: template.default_config,
                        version: template.version,
                    };
                    if let Err(e) = registries
                        .node_templates()
                        .register(key, Arc::new(restored_template))
                    {
                        warn!(error = %e, "hydrate persisted node template skipped");
                    } else {
                        restored += 1;
                    }
                }
                if restored > 0 {
                    info!(
                        "Restored {} persisted node template(s) from storage",
                        restored
                    );
                }
            }
            // Hydrate persisted workflows into the runtime registry so tool
            // dispatch and subgraph resolution see them after restart. Each
            // workflow keeps the published state its definition carries, so
            // a published workflow stays in the template library.
            if let Ok(workflows) = storage_ctx
                .workflow
                .list(Some(
                    wf_storage::adapter::workflow::WorkflowListOptions::default(),
                ))
                .await
            {
                let mut restored = 0usize;
                for workflow in workflows {
                    let key = workflow.id.to_string();
                    if registries.workflows().has(&key) {
                        warn!(
                            workflow_id = %key,
                            "persisted workflow is shadowed by a predefined/plugin registry entry"
                        );
                        continue;
                    }
                    if let Err(e) =
                        wf_api::workflow::upsert_workflow_registry(&registries, &workflow)
                    {
                        warn!(error = %e, "hydrate persisted workflow skipped");
                    } else {
                        restored += 1;
                    }
                }
                if restored > 0 {
                    info!("Restored {} persisted workflow(s) from storage", restored);
                }
            }
        }

        assembly_ledger.mark_complete(BootstrapPhase::ModelAndResources);

        let (shutdown_handle, _shutdown_waiter) = shutdown_channel();

        // Stage 5: execution dispatch. The composite agent/workflow callback
        // is registered on both the global callback singleton and the shared
        // tool registry so builtin dispatch tools resolve at runtime.
        // Execution callback assembly: a composite covering agent and
        // workflow dispatch, registered on both the global callback
        // singleton and the shared tool registry. Fixes the production path
        // where builtin dispatch tools previously failed with
        // CallbackNotRegistered.
        let agent_limits = config.limits.agent.clone().unwrap_or_default();
        let agent_executor = std::sync::Arc::new(
            wf_agent::executor::AgentLoopExecutor::new(llm_gateway.clone(), tool_registry.clone())
                .with_shared_registry(agent_registry.clone())
                .with_max_iterations_cap(
                    agent_limits
                        .max_iterations_cap
                        .unwrap_or(wf_agent::constants::AGENT_MAX_ITERATIONS_CAP),
                )
                .with_max_iterations(
                    agent_limits
                        .default_max_iterations
                        .unwrap_or(wf_agent::constants::DEFAULT_MAX_ITERATIONS),
                )
                .with_max_sub_agent_depth(
                    agent_limits
                        .max_sub_agent_depth
                        .unwrap_or(wf_types::execution::MAX_EXECUTION_DEPTH),
                )
                .with_max_concurrent({
                    let max = agent_limits.max_concurrent.unwrap_or(0);
                    if max == 0 {
                        std::thread::available_parallelism()
                            .map(|n| n.get())
                            .unwrap_or(4)
                    } else {
                        max as usize
                    }
                })
                .with_hook_handler_registry(hook_handler_registry.clone())
                .with_signal_bus(signal_bus.clone())
                .with_compaction_limits(
                    config
                        .limits
                        .compaction
                        .clone()
                        .unwrap_or_else(wf_execution_shared::compaction::builtin_compaction_limits),
                )
                .with_settle_timeout_ms(
                    config
                        .limits
                        .compression
                        .as_ref()
                        .and_then(|c| c.settle_timeout_ms)
                        .unwrap_or(wf_execution_shared::DEFAULT_COMPRESSION_SETTLE_TIMEOUT_MS),
                ),
        );
        let mut workflow_callback =
            wf_workflow::execution_callback::WorkflowExecutionCallback::new(tool_registry.clone())
                .with_gateway(llm_gateway.clone())
                .with_event_bus(event_bus.clone())
                .with_sandbox(sandbox_runtime.clone())
                .with_agent_loop_registry(agent_registry.clone())
                .with_hook_handler_registry(hook_handler_registry.clone())
                .with_signal_bus(signal_bus.clone())
                .with_prompt_update_config(config.prompt_update.clone());
        // Callback-launched workflows share the direct path's persisted
        // prompt-update confirmation flow. The handler slot starts
        // empty (nothing registers a notification handler on this
        // bootstrap path); persistence and bus events carry the ask.
        if let Some(storage_ctx) = storage_manager.shared_context() {
            let handler = wf_api::agent::composition::PersistedPromptUpdateHandler::from_parts(
                storage_ctx,
                event_bus.clone(),
                Arc::new(tokio::sync::RwLock::new(None)),
                config.prompt_update.clone(),
                Arc::new(wf_api::infra::context::PromptUpdateDeferrals::default()),
            );
            workflow_callback = workflow_callback.with_prompt_update_handler(Arc::new(handler));
        }
        if let Some(metrics) = metrics.as_ref() {
            workflow_callback = workflow_callback.with_metrics(metrics.registry().clone());
        }
        let workflow_callback = Arc::new(workflow_callback);
        // Register every registered workflow template so the execute_workflow
        // tool can resolve it at runtime. Definition-level hooks travel with
        // the template and are executed per node (BEFORE_EXECUTE /
        // AFTER_EXECUTE). The same executable graph also goes into the
        // process-wide graph registry, which is where SUBGRAPH nodes resolve
        // their child workflow by id at execution time.
        for id in wf_core::registry::Registry::list(registries.workflows()) {
            if let Some(template) = wf_core::registry::Registry::get(registries.workflows(), &id) {
                let graph = crate::trigger_listener::template_to_graph(&template);
                wf_workflow::register_graph(&id, graph.clone());
                let hooks = template
                    .definition
                    .hooks
                    .as_ref()
                    .map(|hooks| hooks.iter().map(Into::into).collect())
                    .unwrap_or_default();
                workflow_callback.register_workflow_with_hooks(
                    wf_types::Id::from(id.clone()),
                    graph,
                    hooks,
                );
            }
        }
        let composite = std::sync::Arc::new(
            crate::execution_callback::CompositeExecutionCallback::new()
                .with_agent(agent_executor.clone())
                .with_workflow(workflow_callback),
        );
        wf_tools::callback::register_execution_callback(composite.clone()).map_err(|e| {
            crate::error::RuntimeError::Config(format!(
                "Failed to register execution callback: {}",
                e
            ))
        })?;
        tool_registry.set_builtin_callback(composite);
        assembly_ledger.mark_complete(BootstrapPhase::ExecutionDispatch);

        // Stage 6: event-driven trigger subsystem (context compression chain
        // plus user trigger templates) over the shared write-back registries.
        // Event-driven trigger subsystem: powers the nested-agent-execution
        // action (HookTriggered etc.) and user trigger templates. The context
        // compression chain is now served by the hook registry: the engine
        // fires the CONTEXT_COMPRESSION_REQUESTED signal synchronously
        // and the compression handler (assembled below) takes over
        // immediately.
        let trigger_subsystem = assemble_trigger_subsystem(TriggerSubsystemDeps {
            registries: registries.clone(),
            event_bus: event_bus.clone(),
            signal_bus: signal_bus.clone(),
            llm_gateway: llm_gateway.clone(),
            tool_registry: tool_registry.clone(),
            sandbox_runtime: sandbox_runtime.clone(),
            agent_executor: agent_executor.clone(),
            agent_registry: agent_registry.clone(),
            hook_handler_registry: hook_handler_registry.clone(),
            storage: storage_manager.shared_context().map(|ctx| {
                Arc::new(ctx.trigger_execution.clone()) as Arc<dyn TriggerExecutionRecorder>
            }),
            schedule_state_store: storage_manager.shared_context().map(|ctx| {
                Arc::new(StorageScheduleStateStore::new(
                    Arc::new(ctx.schedule_cursor.clone()) as Arc<dyn ScheduleCursorStore>,
                )) as Arc<dyn ScheduleStateStore>
            }),
            limits: config.limits.clone(),
        });
        let execution_contexts = trigger_subsystem.execution_contexts;
        let trigger_state_registry = trigger_subsystem.trigger_state_registry;
        let listener = trigger_subsystem.listener;
        assembly_ledger.mark_complete(BootstrapPhase::TriggerSubsystem);

        // Stage 7: file-checkpoint stack (manager + manual watcher + GC
        // timer). The manager is attached to the API context so workflow /
        // agent executions create and restore file snapshots through it and
        // script handlers capture workspace changes.
        #[cfg(feature = "file-checkpoint")]
        let checkpoint_stack = init_file_checkpoint_stack(
            config
                .file_checkpoint
                .as_ref()
                .unwrap_or(&FileCheckpointConfig::default()),
            event_bus.clone(),
        )?;
        #[cfg(feature = "file-checkpoint")]
        let file_checkpoint_manager = checkpoint_stack.manager;
        #[cfg(feature = "file-checkpoint")]
        let checkpoint_event_bridge_handle = checkpoint_stack.event_bridge_handle;
        #[cfg(feature = "file-checkpoint")]
        let manual_change_service = checkpoint_stack.manual_change_service;
        #[cfg(feature = "file-checkpoint")]
        let gc_timer_handle = checkpoint_stack.gc_timer_handle;
        #[cfg(feature = "file-checkpoint")]
        if let (Some(manager), Some(metrics)) = (file_checkpoint_manager.as_ref(), metrics.as_ref())
        {
            manager.set_checkpoint_metrics(metrics.registry().checkpoint());
        }
        // Approval tool (policy `llm` / `manual`): an LLM node can call
        // `approve_changes` to resolve a pending agent approval in-workflow.
        // Registered only when a file checkpoint manager is attached.
        #[cfg(feature = "file-checkpoint")]
        if let Some(manager) = &file_checkpoint_manager {
            crate::approval_tool::register_approval_tools(&tool_registry, manager.clone());
        }
        #[cfg(not(feature = "file-checkpoint"))]
        let (file_checkpoint_manager, checkpoint_event_bridge_handle, gc_timer_handle) =
            (None, None, None);

        let retention = config.retention.clone().unwrap_or_default();
        let file_checkpoint_config = config.file_checkpoint.clone();
        let workspace_collaboration = config
            .file_checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.collaboration.clone())
            .unwrap_or_default();
        workspace_collaboration
            .validate()
            .map_err(crate::error::RuntimeError::Config)?;
        let workspace_root = file_checkpoint_config
            .as_ref()
            .and_then(|checkpoint| checkpoint.workspace_root.as_deref())
            .filter(|root| !root.trim().is_empty())
            .map(std::path::PathBuf::from)
            .map(|root| wf_checkpoint::normalize_workspace_root(&root))
            .or_else(|| {
                #[cfg(feature = "file-checkpoint")]
                {
                    file_checkpoint_manager
                        .as_ref()
                        .and_then(|manager| manager.workspace_root().map(|root| root.to_path_buf()))
                }
                #[cfg(not(feature = "file-checkpoint"))]
                {
                    None
                }
            });
        if let Some(root) = workspace_root.as_ref() {
            let coordinator = wf_checkpoint::WorkspaceCoordinator::for_workspace(
                root,
                workspace_collaboration.clone(),
            );
            #[cfg(feature = "file-checkpoint")]
            if let Some(manager) = file_checkpoint_manager.as_ref() {
                coordinator.attach_checkpoint_manager(manager.clone());
            }
            #[cfg(not(feature = "file-checkpoint"))]
            let _ = coordinator;
        }
        assembly_ledger.mark_complete(BootstrapPhase::FileCheckpoint);

        let mut runtime = Self {
            storage_manager,
            mode_info,
            shutdown_handle,
            _shutdown_waiter,
            registries,
            skill_loader,
            tool_registry,
            mcp_manager,
            acp_manager,
            acp_settings_write_path,
            event_bus,
            metrics,
            llm_gateway,
            litellm_catalog,
            sandbox_runtime,
            execution_contexts,
            trigger_listener: Some(listener.listener),
            trigger_listener_shutdown: Some(listener.shutdown),
            trigger_listener_handle: Some(listener.handle),
            trigger_state_registry,
            hook_handler_registry,
            signal_bus: signal_bus.clone(),
            agent_registry,
            #[cfg(feature = "plugins")]
            plugin_engine,
            event_persistence,
            checkpoint_store,
            keyword_index,
            rag_handles,
            rag_source_service,
            rag_defaults,
            rag_capability_state,
            web_fetch_backend,
            api_ctx: std::sync::OnceLock::new(),
            file_checkpoint_manager,
            file_checkpoint_config,
            workspace_root,
            workspace_collaboration,
            workspace_directories: config.workspace_directories.clone(),
            tool_approval: config.tool_approval.clone(),
            prompt_update: config.prompt_update.clone(),
            #[cfg(feature = "file-checkpoint")]
            manual_change_service,
            checkpoint_event_bridge_handle,
            gc_timer_handle,
            retention_timer_handle: None,
            lsp_reaper_handle: None,
            code_context_sidecar,
            code_context_service: Some(code_context),
            computer_readiness,
            browser_readiness,
            remote_tool_readiness,
            plugin_backend_statuses,
            computer_driver,
            browser_driver,
            presets: config.presets.clone(),
            tools: config.tools.clone(),
            limits: config.limits.clone(),
            retention: retention.clone(),
            user_git: config.user_git.clone(),
            assembly_ledger,
        };
        runtime.attach_rag_capabilities(&config.rag)?;
        runtime.retention_timer_handle =
            crate::retention::spawn_retention_timer(runtime.api_context_arc(), retention);
        // LSP sessions spawn lazily per trusted workspace; bootstrap
        // hands the manager its settings directory, event bus and
        // session budget, and starts the idle reaper.
        #[cfg(feature = "lsp")]
        {
            runtime.lsp_reaper_handle = init_lsp(&config.lsp, runtime.event_bus.clone());
        }
        // Overlay API-managed LLM profiles (and the API-chosen default)
        // over the file-layer registrations so runtime profile edits
        // survive restarts. Failure here must not block startup: file
        // profiles remain authoritative and the skip is logged.
        if let Err(err) =
            wf_api::llm::llm_profile::restore_persisted(&runtime.api_context_arc()).await
        {
            warn!(error = %err, "failed to restore persisted LLM profiles");
        }
        info!("Runtime bootstrap complete");
        Ok(runtime)
    }
}
