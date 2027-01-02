use super::*;

pub struct RegistrarGuard<'a> {
    pub(crate) manager: &'a ContributionManager,
}

impl RegistrarGuard<'_> {
    /// Validate a contribution before registration (non-empty key). Invalid
    /// contributions are rejected with an error the caller must propagate,
    /// so a plugin never silently runs with missing contributions.
    pub(crate) fn validate(
        &self,
        plugin_id: &str,
        contribution_type: ContributionType,
        key: &str,
    ) -> PluginResult<()> {
        match crate::contributions::validation::validate_contribution(
            plugin_id,
            contribution_type,
            key,
        ) {
            Some(message) => {
                tracing::warn!(plugin_id, %contribution_type, key, "{message}");
                Err(PluginError::InvalidContribution {
                    plugin_id: plugin_id.to_owned(),
                    message,
                })
            }
            None => Ok(()),
        }
    }

    fn has_permission(&self, permission: crate::manifest::PluginPermission) -> bool {
        wf_common::lock::read_ok(self.manager.current_plugin_permissions.read())
            .contains(&permission)
    }

    /// Reject a contribution when the plugin's manifest did not declare the
    /// capability it requires. Every backend registers through this guard,
    /// so one check covers native, Lua and wasm alike.
    fn require_permission(
        &self,
        plugin_id: &str,
        permission: crate::manifest::PluginPermission,
        what: &str,
    ) -> PluginResult<()> {
        if self.has_permission(permission) {
            return Ok(());
        }
        let message = format!(
            "{what} needs the `{}` permission, which the manifest does not declare",
            permission.as_str()
        );
        tracing::warn!(plugin_id, "{message}");
        Err(PluginError::InvalidContribution {
            plugin_id: plugin_id.to_owned(),
            message,
        })
    }

    /// LLM codecs accept either the fine-grained `llm_codec` permission or
    /// the coarse `llm` permission, matching manifest provider sync.
    fn require_codec_permission(&self, plugin_id: &str, what: &str) -> PluginResult<()> {
        if self.has_permission(crate::manifest::PluginPermission::LlmCodec)
            || self.has_permission(crate::manifest::PluginPermission::Llm)
        {
            return Ok(());
        }
        let message = format!(
            "{what} needs the `llm_codec` (or `llm`) permission, which the manifest does not declare"
        );
        tracing::warn!(plugin_id, "{message}");
        Err(PluginError::InvalidContribution {
            plugin_id: plugin_id.to_owned(),
            message,
        })
    }
}

impl ContributionRegistrar for RegistrarGuard<'_> {
    fn register_event_handler(
        &mut self,
        event_type: &str,
        handler: Arc<dyn PluginEventHandler>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::EventHandler, event_type)?;
        self.manager
            .event_handler_registry
            .register(event_type.into(), plugin_id, handler);
        Ok(())
    }
    fn register_node_type(
        &mut self,
        type_name: &str,
        handler: Arc<dyn PluginNodeHandler>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::NodeType, type_name)?;
        self.manager
            .check_conflict(ContributionType::NodeType.as_str(), type_name, || {
                self.manager.node_type_registry.get_owner(type_name)
            })?;
        self.manager
            .node_type_registry
            .register(type_name.into(), plugin_id, handler);
        Ok(())
    }

    fn register_tool_type(
        &mut self,
        type_name: &str,
        executor: Arc<dyn PluginToolExecutor>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::Tool,
            &format!("tool type '{type_name}'"),
        )?;
        self.validate(&plugin_id, ContributionType::ToolType, type_name)?;
        self.manager
            .check_conflict(ContributionType::ToolType.as_str(), type_name, || {
                self.manager.tool_type_registry.get_owner(type_name)
            })?;
        self.manager
            .tool_type_registry
            .register(type_name.into(), plugin_id, executor);
        Ok(())
    }
    fn register_llm_provider(
        &mut self,
        name: &str,
        codec: Arc<dyn PluginLlmCodec>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_codec_permission(&plugin_id, &format!("llm codec '{name}'"))?;
        self.validate(&plugin_id, ContributionType::LlmFormat, name)?;
        self.manager
            .check_conflict(ContributionType::LlmFormat.as_str(), name, || {
                self.manager.llm_registry.get_owner(name)
            })?;
        self.manager
            .llm_registry
            .register(name.into(), plugin_id, codec);
        Ok(())
    }

    fn register_llm_auth(&mut self, name: &str, auth: Arc<dyn PluginLlmAuth>) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::LlmAuth,
            &format!("llm auth '{name}'"),
        )?;
        self.validate(&plugin_id, ContributionType::LlmAuth, name)?;
        self.manager
            .check_conflict(ContributionType::LlmAuth.as_str(), name, || {
                self.manager.llm_auth_registry.get_owner(name)
            })?;
        self.manager
            .llm_auth_registry
            .register(name.into(), plugin_id, auth);
        Ok(())
    }

    fn register_llm_images(
        &mut self,
        name: &str,
        images: Arc<dyn PluginLlmImages>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::LlmImages,
            &format!("llm images '{name}'"),
        )?;
        self.validate(&plugin_id, ContributionType::LlmImages, name)?;
        self.manager
            .check_conflict(ContributionType::LlmImages.as_str(), name, || {
                self.manager.llm_images_registry.get_owner(name)
            })?;
        self.manager
            .llm_images_registry
            .register(name.into(), plugin_id, images);
        Ok(())
    }

    fn register_llm_provider_definition(
        &mut self,
        definition: wf_types::llm::LlmProviderDefinition,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        let has_codec = self.has_permission(crate::manifest::PluginPermission::LlmCodec)
            || self.has_permission(crate::manifest::PluginPermission::Llm);
        let has_auth = definition.auth.is_some()
            && self.has_permission(crate::manifest::PluginPermission::LlmAuth);
        if !has_codec && !has_auth {
            let message = format!(
                "provider definition '{}' needs the `llm_codec` permission, or `llm_auth` for an auth-only entry",
                definition.id
            );
            tracing::warn!(plugin_id, "{message}");
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        if definition.id.trim().is_empty() {
            return Err(PluginError::InvalidContribution {
                plugin_id,
                message: "provider definition id must not be empty".to_string(),
            });
        }
        if let wf_types::llm::LlmFormat::Custom(name) = &definition.format {
            if name.trim().is_empty() {
                return Err(PluginError::InvalidContribution {
                    plugin_id,
                    message: format!(
                        "provider definition '{}' format must not be empty",
                        definition.id
                    ),
                });
            }
        }
        let key = definition.id.clone();
        self.manager
            .llm_provider_definitions
            .register(key, plugin_id, Arc::new(definition));
        Ok(())
    }
    fn register_workflow(&mut self, id: &str, wf: WorkflowTemplate) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::Workflow, id)?;
        self.manager
            .check_conflict(ContributionType::Workflow.as_str(), id, || {
                self.manager.workflow_registry.get_owner(id)
            })?;
        self.manager
            .workflow_registry
            .register(id.into(), plugin_id, Arc::new(wf));
        Ok(())
    }

    fn register_prompt(&mut self, id: &str, template: Template) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::Prompt, id)?;
        self.manager
            .check_conflict(ContributionType::Prompt.as_str(), id, || {
                self.manager.prompt_registry.get_owner(id)
            })?;
        self.manager
            .prompt_registry
            .register(id.into(), plugin_id, Arc::new(template));
        Ok(())
    }

    fn register_fragment(&mut self, id: &str, fragment: SystemPromptFragment) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::Fragment, id)?;
        self.manager
            .check_conflict(ContributionType::Fragment.as_str(), id, || {
                self.manager.fragment_registry.get_owner(id)
            })?;
        self.manager
            .fragment_registry
            .register(id.into(), plugin_id, Arc::new(fragment));
        Ok(())
    }

    fn register_agent_template(&mut self, id: &str, agent: AgentTemplate) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::AgentTemplate, id)?;
        self.manager
            .check_conflict(ContributionType::AgentTemplate.as_str(), id, || {
                self.manager.agent_template_registry.get_owner(id)
            })?;
        self.manager
            .agent_template_registry
            .register(id.into(), plugin_id, Arc::new(agent));
        Ok(())
    }

    fn register_node_template(&mut self, id: &str, node: NodeTemplate) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::NodeTemplate, id)?;
        self.manager
            .check_conflict(ContributionType::NodeTemplate.as_str(), id, || {
                self.manager.node_template_registry.get_owner(id)
            })?;
        self.manager
            .node_template_registry
            .register(id.into(), plugin_id, Arc::new(node));
        Ok(())
    }

    fn register_trigger(&mut self, id: &str, trigger: TriggerTemplate) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::Trigger, id)?;
        self.manager
            .check_conflict(ContributionType::Trigger.as_str(), id, || {
                self.manager.trigger_registry.get_owner(id)
            })?;
        self.manager
            .trigger_registry
            .register(id.into(), plugin_id, Arc::new(trigger));
        Ok(())
    }

    fn register_tool_description(
        &mut self,
        id: &str,
        description: ToolDescriptionData,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::ToolDescription,
            &format!("tool description '{id}'"),
        )?;
        self.validate(&plugin_id, ContributionType::ToolDescription, id)?;
        self.manager
            .check_conflict(ContributionType::ToolDescription.as_str(), id, || {
                self.manager.tool_description_registry.get_owner(id)
            })?;
        self.manager.tool_description_registry.register(
            id.into(),
            plugin_id,
            Arc::new(description),
        );
        Ok(())
    }

    fn register_tool(&mut self, id: &str, tool: ToolDef) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::Tool,
            &format!("tool '{id}'"),
        )?;
        self.validate(&plugin_id, ContributionType::Tool, id)?;
        self.manager
            .check_conflict(ContributionType::Tool.as_str(), id, || {
                self.manager.tool_registry.get_owner(id)
            })?;
        self.manager
            .tool_registry
            .register(id.into(), plugin_id, Arc::new(tool));
        Ok(())
    }
    fn register_integration_backend(
        &mut self,
        backend: PluginIntegrationBackend,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = backend.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        // The `integration` permission gates the whole backend: without it
        // a plugin can still contribute plain tools, but never a shared
        // subprocess or endpoint under a common prefix.
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::Integration,
            &format!("integration backend '{}'", backend.name),
        )?;
        let key = backend.name.clone();
        self.validate(&plugin_id, ContributionType::IntegrationBackend, &key)?;
        self.manager
            .check_conflict(ContributionType::IntegrationBackend.as_str(), &key, || {
                self.manager.integration_backend_registry.get_owner(&key)
            })?;
        self.manager
            .integration_backend_registry
            .register(key, plugin_id, Arc::new(backend));
        Ok(())
    }
    fn register_text_analyzer(
        &mut self,
        name: &str,
        analyzer: Arc<dyn PluginTextAnalyzer>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::VectorEncoding,
            &format!("text analyzer '{name}'"),
        )?;
        self.validate(&plugin_id, ContributionType::TextAnalyzer, name)?;
        self.manager
            .check_conflict(ContributionType::TextAnalyzer.as_str(), name, || {
                self.manager.text_analyzer_registry.get_owner(name)
            })?;
        self.manager
            .text_analyzer_registry
            .register(name.into(), plugin_id, analyzer);
        Ok(())
    }
    fn register_vector_encoding(
        &mut self,
        name: &str,
        encoding: Arc<dyn PluginVectorEncoding>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::VectorEncoding,
            &format!("vector encoding '{name}'"),
        )?;
        self.validate(&plugin_id, ContributionType::VectorEncoding, name)?;
        self.manager
            .check_conflict(ContributionType::VectorEncoding.as_str(), name, || {
                self.manager.vector_encoding_registry.get_owner(name)
            })?;
        self.manager
            .vector_encoding_registry
            .register(name.into(), plugin_id, encoding);
        Ok(())
    }
    fn register_metadata_extractor(
        &mut self,
        name: &str,
        extractor: Arc<dyn PluginMetadataExtractor>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::MetadataExtractor, name)?;
        self.manager
            .check_conflict(ContributionType::MetadataExtractor.as_str(), name, || {
                self.manager.metadata_extractor_registry.get_owner(name)
            })?;
        self.manager
            .metadata_extractor_registry
            .register(name.into(), plugin_id, extractor);
        Ok(())
    }
    fn register_chunk_splitter(
        &mut self,
        name: &str,
        splitter: Arc<dyn PluginChunkSplitter>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::ChunkSplitter, name)?;
        self.manager
            .check_conflict(ContributionType::ChunkSplitter.as_str(), name, || {
                self.manager.chunk_splitter_registry.get_owner(name)
            })?;
        self.manager
            .chunk_splitter_registry
            .register(name.into(), plugin_id, splitter);
        Ok(())
    }
    fn register_route_selector(
        &mut self,
        name: &str,
        selector: Arc<dyn PluginRouteSelector>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::RouteSelector, name)?;
        self.manager
            .check_conflict(ContributionType::RouteSelector.as_str(), name, || {
                self.manager.route_selector_registry.get_owner(name)
            })?;
        self.manager
            .route_selector_registry
            .register(name.into(), plugin_id, selector);
        Ok(())
    }
    fn register_postprocessor(
        &mut self,
        name: &str,
        postprocessor: Arc<dyn PluginPostprocessor>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::Postprocessor, name)?;
        self.manager
            .check_conflict(ContributionType::Postprocessor.as_str(), name, || {
                self.manager.postprocessor_registry.get_owner(name)
            })?;
        self.manager
            .postprocessor_registry
            .register(name.into(), plugin_id, postprocessor);
        Ok(())
    }
    fn register_eval_judge(
        &mut self,
        name: &str,
        judge: Arc<dyn PluginEvalJudge>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::EvalJudge, name)?;
        self.manager
            .check_conflict(ContributionType::EvalJudge.as_str(), name, || {
                self.manager.eval_judge_registry.get_owner(name)
            })?;
        self.manager
            .eval_judge_registry
            .register(name.into(), plugin_id, judge);
        Ok(())
    }
    fn register_hook_handler(
        &mut self,
        name: &str,
        handler: Arc<dyn PluginHookHandler>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.validate(&plugin_id, ContributionType::HookHandler, name)?;
        self.manager
            .check_conflict(ContributionType::HookHandler.as_str(), name, || {
                self.manager.hook_handler_registry.get_owner(name)
            })?;
        self.manager
            .hook_handler_registry
            .register(name.into(), plugin_id, handler);
        Ok(())
    }
    fn register_cli_command(&mut self, command: PluginCliCommand) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = command.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = command.id.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("cli command '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::CliCommand, &key)?;
        self.manager
            .check_conflict(ContributionType::CliCommand.as_str(), &key, || {
                self.manager.cli_command_registry.get_owner(&key)
            })?;
        self.manager
            .cli_command_registry
            .register(key, plugin_id, Arc::new(command));
        Ok(())
    }
    fn register_completion_provider(&mut self, source: PluginCompletionSource) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = source.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = source.id.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("completion provider '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::CompletionProvider, &key)?;
        self.manager
            .check_conflict(ContributionType::CompletionProvider.as_str(), &key, || {
                self.manager.completion_provider_registry.get_owner(&key)
            })?;
        self.manager
            .completion_provider_registry
            .register(key, plugin_id, Arc::new(source));
        Ok(())
    }
    fn register_setting_field(&mut self, field: PluginSettingField) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = field.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = field.key.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("setting field '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::SettingField, &key)?;
        self.manager
            .check_conflict(ContributionType::SettingField.as_str(), &key, || {
                self.manager.setting_field_registry.get_owner(&key)
            })?;
        self.manager
            .setting_field_registry
            .register(key, plugin_id, Arc::new(field));
        Ok(())
    }
    fn register_tool_summary(&mut self, summary: PluginToolSummary) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = summary.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = summary.tool_name.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("tool summary '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::ToolSummary, &key)?;
        self.manager
            .check_conflict(ContributionType::ToolSummary.as_str(), &key, || {
                self.manager.tool_summary_registry.get_owner(&key)
            })?;
        self.manager
            .tool_summary_registry
            .register(key, plugin_id, Arc::new(summary));
        Ok(())
    }
    fn register_markdown_transformer(&mut self, rule: PluginMarkdownRule) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = rule.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = rule.id.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("markdown rule '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::MarkdownTransformer, &key)?;
        self.manager.check_conflict(
            ContributionType::MarkdownTransformer.as_str(),
            &key,
            || self.manager.markdown_transformer_registry.get_owner(&key),
        )?;
        self.manager
            .markdown_transformer_registry
            .register(key, plugin_id, Arc::new(rule));
        Ok(())
    }
    fn register_ui_slot(&mut self, contribution: PluginSlotContribution) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        if let Err(message) = contribution.validate() {
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        let key = contribution.id.clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::CliUi,
            &format!("ui slot '{}'", key),
        )?;
        self.validate(&plugin_id, ContributionType::UiSlot, &key)?;
        self.manager
            .check_conflict(ContributionType::UiSlot.as_str(), &key, || {
                self.manager.ui_slot_registry.get_owner(&key)
            })?;
        self.manager
            .ui_slot_registry
            .register(key, plugin_id, Arc::new(contribution));
        Ok(())
    }
    fn register_middleware(
        &mut self,
        phase: MiddlewarePhase,
        priority: i32,
        handler: Arc<dyn PluginMiddlewareHandler>,
    ) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        // Registered-but-never-dispatched points are the failure mode this
        // check exists to prevent: reject them here instead of letting a
        // plugin believe it is wired.
        if let Err(message) = phase.validate_registration() {
            tracing::warn!(plugin_id, phase = phase.as_str(), "{message}");
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        if let Some(required) =
            crate::contributions::validation::required_permission_for_phase(&phase)
        {
            let granted = wf_common::lock::read_ok(self.manager.current_plugin_permissions.read())
                .contains(&required);
            if !granted {
                let message = format!(
                    "middleware phase `{}` requires the `{}` permission, which the manifest does not declare",
                    phase.as_str(),
                    required.as_str()
                );
                tracing::warn!(plugin_id, "{message}");
                return Err(PluginError::InvalidContribution { plugin_id, message });
            }
        }
        let key = phase.as_str().to_string();
        self.validate(&plugin_id, ContributionType::Middleware, &key)?;
        self.manager
            .middleware_registry
            .register(key, plugin_id, (priority, handler));
        Ok(())
    }
    fn register_workspace_directory(&mut self, declaration: serde_json::Value) -> PluginResult<()> {
        let plugin_id = wf_common::lock::read_ok(self.manager.current_plugin_id.read()).clone();
        self.require_permission(
            &plugin_id,
            crate::manifest::PluginPermission::Filesystem,
            "workspace directory declaration",
        )?;
        let id = declaration
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        if id.trim().is_empty() || id.contains('/') || id.contains(' ') {
            let message =
                "workspace directory declaration requires a single-token `id`".to_string();
            return Err(PluginError::InvalidContribution { plugin_id, message });
        }
        self.validate(&plugin_id, ContributionType::WorkspaceDirectory, &id)?;
        self.manager
            .check_conflict(ContributionType::WorkspaceDirectory.as_str(), &id, || {
                self.manager.workspace_directory_registry.get_owner(&id)
            })?;
        self.manager
            .workspace_directory_registry
            .register(id, plugin_id, Arc::new(declaration));
        Ok(())
    }
}
