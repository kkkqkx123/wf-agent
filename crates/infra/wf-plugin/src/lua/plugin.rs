use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;

use wf_types::MiddlewarePhase;

use crate::context::PluginContext;
use crate::contributions::registrar::ContributionRegistrar;
use crate::error::{PluginError, PluginResult};
use crate::manifest::PluginManifest;
use crate::plugin::Plugin;

use super::bridge;
use super::codec;
use super::handlers;
use super::pool;

/// A registered Lua callback whose registry key must be refreshed after the
/// interpreter state is rebuilt: `RegistryKey` values are tied to one Lua
/// state, so swapping the state would otherwise leave every handler stale.
struct LuaBinding {
    id: String,
    slot: Arc<Mutex<mlua::RegistryKey>>,
}

fn binding_id(kind: u8, name: &str, phase: &str, priority: i32) -> String {
    if kind == 6 {
        format!("6:{phase}:{priority}")
    } else {
        format!("{kind}:{name}")
    }
}

pub struct LuaPlugin {
    manifest: PluginManifest,
    lua: Arc<Mutex<mlua::Lua>>,
    script: Arc<String>,
    limits: pool::LuaExecutionLimits,
    /// Latest plugin runtime configuration (from `on_load`, `on_activate`, or
    /// `on_config_change`). Tool and event handlers attach it to their context
    /// tables, and a state rebuild replays `on_load` with it.
    runtime_config: Arc<RwLock<serde_json::Value>>,
    /// Shared registry-key handles of every registered callback; a state
    /// rebuild rebinds them to the fresh interpreter before swapping.
    bindings: Arc<Mutex<Vec<LuaBinding>>>,
}

impl LuaPlugin {
    pub fn new(manifest: PluginManifest, lua: mlua::Lua, script: Arc<String>) -> Self {
        Self {
            manifest,
            lua: Arc::new(Mutex::new(lua)),
            script,
            limits: pool::LuaExecutionLimits::default(),
            runtime_config: Arc::new(RwLock::new(serde_json::Value::Null)),
            bindings: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn remember_config(&self, config: &serde_json::Value) {
        wf_common::lock::write_ok(self.runtime_config.write()).clone_from(config);
    }

    pub fn with_limits(mut self, limits: pool::LuaExecutionLimits) -> Self {
        self.limits = limits;
        self
    }

    fn is_limit_error(error: &PluginError) -> bool {
        match error {
            PluginError::LuaError(message) => {
                message.contains("timed out") || message.contains("memory limit")
            }
            PluginError::Timeout { .. } => true,
            _ => false,
        }
    }

    /// Re-run `register_contributions` on a freshly built state and collect
    /// its callbacks by binding id, so the rebuild can rebind every handler.
    fn collect_reload_bindings(
        state: &mlua::Lua,
    ) -> PluginResult<std::collections::HashMap<String, mlua::RegistryKey>> {
        let mut out = std::collections::HashMap::new();
        let plugin_table: mlua::Table = match state.globals().get("plugin") {
            Ok(t) => t,
            Err(_) => return Ok(out),
        };
        let register_fn: mlua::Function = match plugin_table.get("register_contributions") {
            Ok(f) => f,
            Err(_) => return Ok(out),
        };
        let contribs: mlua::Value = match register_fn.call(()) {
            Ok(v) => v,
            Err(e) => return Err(PluginError::LuaError(e.to_string())),
        };
        let contribs_table: mlua::Table = match contribs {
            mlua::Value::Table(t) => t,
            _ => return Ok(out),
        };
        {
            let mut extract = |type_key: &str, handler_key: &str, kind: u8| {
                if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>(type_key) {
                    for (name, handler_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                        if let Ok(func) = handler_tbl.get::<mlua::Function>(handler_key) {
                            if let Ok(key) = state.create_registry_value(&func) {
                                out.insert(binding_id(kind, &name, "", 0), key);
                            }
                        }
                    }
                }
            };
            extract("node_types", "execute", 0);
            extract("tool_types", "execute", 1);
            extract("event_handlers", "handle", 4);
            extract("hook_handlers", "handle", 9);
        }
        if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("llm_codecs") {
            for (name, codec_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                if let Ok(key) = state.create_registry_value(&codec_tbl) {
                    out.insert(binding_id(2, &name, "", 0), key);
                }
            }
        }
        if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("llm_auths") {
            for (name, auth_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                if let Ok(key) = state.create_registry_value(&auth_tbl) {
                    out.insert(binding_id(8, &name, "", 0), key);
                }
            }
        }
        if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("middleware") {
            for (_, mw_tbl) in t.pairs::<i32, mlua::Table>().flatten() {
                let phase: String = mw_tbl.get("phase").unwrap_or_default();
                let priority: i32 = mw_tbl.get("priority").unwrap_or(0);
                if let Ok(func) = mw_tbl.get::<mlua::Function>("handle") {
                    if let Ok(key) = state.create_registry_value(&func) {
                        out.insert(binding_id(6, "", &phase, priority), key);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Replace the interpreter state after a timeout or memory-limit failure.
    ///
    /// Rebuilding re-evaluates the script, which wipes any script globals the
    /// author derived from configuration in `on_load`. When the last context
    /// is known it is replayed against the fresh state so configuration
    /// cached in globals survives; a replay failure is logged and never
    /// replaces the original limit error.
    fn reload_state(
        lua: &Arc<Mutex<mlua::Lua>>,
        script: &Arc<String>,
        limits: pool::LuaExecutionLimits,
        bindings: &Arc<Mutex<Vec<LuaBinding>>>,
        replay: Option<(String, serde_json::Value)>,
    ) {
        let fresh = (|| -> PluginResult<mlua::Lua> {
            let state = wf_sandbox::strategy::lua::mlua_sandbox::create_restricted_lua()
                .map_err(|e| PluginError::LuaError(e.to_string()))?;
            wf_sandbox::strategy::lua::mlua_sandbox::apply_plugin_sandbox(&state)
                .map_err(|e| PluginError::LuaError(e.to_string()))?;
            state
                .load(script.as_str())
                .eval::<mlua::Value>()
                .map_err(|e| PluginError::LuaError(e.to_string()))?;
            Ok(state)
        })();
        let Ok(state) = fresh else {
            return;
        };
        let plugin_label = replay
            .as_ref()
            .map(|(id, _)| id.clone())
            .unwrap_or_else(|| "<unknown>".to_string());
        // Registry keys belong to one Lua state: rebind every registered
        // callback before the swap. If the fresh script no longer declares a
        // registered callback, abort the rebuild so the existing handlers
        // keep working against the old state instead of failing at dispatch.
        let mut fresh_bindings = match Self::collect_reload_bindings(&state) {
            Ok(map) => map,
            Err(e) => {
                tracing::error!(
                    "lua plugin '{}' state rebuild aborted: re-reading contributions failed: {}",
                    plugin_label,
                    e
                );
                return;
            }
        };
        {
            let list = wf_common::lock::lock_ok(bindings.lock());
            let missing: Vec<String> = list
                .iter()
                .filter(|binding| !fresh_bindings.contains_key(&binding.id))
                .map(|binding| binding.id.clone())
                .collect();
            if !missing.is_empty() {
                tracing::error!(
                    "lua plugin '{}' state rebuild aborted: registered callbacks missing from the fresh script: {:?}",
                    plugin_label,
                    missing
                );
                return;
            }
            for binding in list.iter() {
                if let Some(key) = fresh_bindings.remove(&binding.id) {
                    *wf_common::lock::lock_ok(binding.slot.lock()) = key;
                }
            }
        }
        if let Some((plugin_id, config)) = replay {
            let replay_result = (|| -> PluginResult<()> {
                bridge::arm_hook(&state, limits)?;
                let plugin_table: mlua::Table = state
                    .globals()
                    .get("plugin")
                    .map_err(|e| PluginError::LuaError(e.to_string()))?;
                let outcome = match plugin_table.get::<mlua::Function>("on_load") {
                    Ok(hook) => {
                        let ctx = state
                            .create_table()
                            .map_err(|e| PluginError::LuaError(e.to_string()))?;
                        ctx.set("plugin_id", plugin_id.as_str())
                            .map_err(|e| PluginError::LuaError(e.to_string()))?;
                        ctx.set("config", bridge::to_lua_value(&state, &config))
                            .map_err(|e| PluginError::LuaError(e.to_string()))?;
                        hook.call::<()>(ctx)
                            .map_err(|e| PluginError::LuaError(e.to_string()))
                    }
                    Err(_) => Ok(()),
                };
                state.remove_hook();
                outcome
            })();
            if let Err(e) = replay_result {
                tracing::warn!(
                    "lua plugin '{}' on_load replay after state rebuild failed: {}",
                    plugin_id,
                    e
                );
            }
        }
        if let Ok(mut locked) = lua.lock() {
            *locked = state;
        }
    }

    /// Run a named plugin lifecycle hook on the blocking pool so a slow or
    /// infinite Lua hook never pins a tokio worker (and the `PluginGuard`
    /// timeout can actually fire).
    async fn call_hook(&self, hook_name: &'static str, ctx: PluginContext) -> PluginResult<()> {
        let lua = self.lua.clone();
        let script = self.script.clone();
        let limits = self.limits;
        let bindings = self.bindings.clone();
        let manifest_id = self.manifest.id.clone();
        let replay = Some((ctx.plugin_id.clone(), ctx.config.clone()));
        let result = bridge::run_lua_blocking(move || {
            let locked = lua
                .lock()
                .map_err(|e| PluginError::LuaError(e.to_string()))?;

            bridge::arm_hook(&locked, limits)?;
            let outcome = (|| -> PluginResult<()> {
                let plugin_table: mlua::Table = locked
                    .globals()
                    .get("plugin")
                    .map_err(|e| PluginError::LuaError(e.to_string()))?;

                let hook: mlua::Function = match plugin_table.get(hook_name) {
                    Ok(f) => f,
                    Err(_) => {
                        tracing::debug!("lua plugin '{}' has no hook '{}'", manifest_id, hook_name);
                        return Ok(());
                    }
                };

                let ctx_tbl = bridge::build_lua_context(&locked, &ctx)?;
                hook.call::<()>(ctx_tbl)
                    .map_err(|e| PluginError::LuaError(e.to_string()))
            })();
            locked.remove_hook();
            if outcome.as_ref().is_err_and(Self::is_limit_error) {
                drop(locked);
                Self::reload_state(&lua, &script, limits, &bindings, replay);
            }
            outcome
        })
        .await;
        result
    }
}

// Plugin trait implementation

#[async_trait]
impl Plugin for LuaPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    async fn on_load(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.remember_config(&ctx.config);
        self.call_hook("on_load", ctx.clone()).await
    }

    async fn on_unload(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.call_hook("on_unload", ctx.clone()).await
    }

    async fn on_activate(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.remember_config(&ctx.config);
        self.call_hook("on_activate", ctx.clone()).await
    }

    async fn on_deactivate(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.call_hook("on_deactivate", ctx.clone()).await
    }

    async fn on_config_change(&self, config: &serde_json::Value) -> PluginResult<()> {
        self.remember_config(config);
        let lua = self.lua.clone();
        let script = self.script.clone();
        let limits = self.limits;
        let bindings = self.bindings.clone();
        let manifest_id = self.manifest.id.clone();
        let config = config.clone();
        let replay = Some((manifest_id, config.clone()));
        bridge::run_lua_blocking(move || {
            let locked = match lua.lock() {
                Ok(l) => l,
                Err(e) => return Err(PluginError::LuaError(e.to_string())),
            };
            if bridge::arm_hook(&locked, limits).is_err() {
                return Err(PluginError::LuaError("lua hook setup failed".into()));
            }
            let outcome = (|| -> PluginResult<()> {
                let plugin_table: mlua::Table = match locked.globals().get("plugin") {
                    Ok(t) => t,
                    Err(_) => return Ok(()),
                };
                let hook: mlua::Function = match plugin_table.get("on_config_change") {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                };
                let cfg_val = bridge::to_lua_value(&locked, &config);
                hook.call::<()>(cfg_val)
                    .map_err(|e| PluginError::LuaError(e.to_string()))
            })();
            locked.remove_hook();
            if outcome.as_ref().is_err_and(LuaPlugin::is_limit_error) {
                drop(locked);
                LuaPlugin::reload_state(&lua, &script, limits, &bindings, replay);
            }
            outcome
        })
        .await
    }

    fn register_contributions(
        &self,
        registrar: &mut dyn ContributionRegistrar,
    ) -> PluginResult<()> {
        struct RegEntry {
            name: String,
            key: mlua::RegistryKey,
            kind: u8,
            phase: String,
            priority: i32,
        }
        let (entries, lua_tools, lua_tool_descriptions, lua_backends): (
            Vec<RegEntry>,
            Vec<wf_types::tool::Tool>,
            Vec<wf_types::tool_description::ToolDescriptionData>,
            Vec<wf_plugin_sdk::PluginIntegrationBackend>,
        ) = {
            let locked = match self.lua.lock() {
                Ok(l) => l,
                Err(_) => {
                    return Err(PluginError::Internal("lua state lock poisoned".into()));
                }
            };
            if bridge::arm_hook(&locked, self.limits).is_err() {
                return Err(PluginError::LuaError("lua hook setup failed".into()));
            }

            let plugin_table: mlua::Table = match locked.globals().get("plugin") {
                Ok(t) => t,
                Err(_) => {
                    locked.remove_hook();
                    return Ok(());
                }
            };
            let register_fn: mlua::Function = match plugin_table.get("register_contributions") {
                Ok(f) => f,
                Err(_) => {
                    locked.remove_hook();
                    return Ok(());
                }
            };
            let contribs: mlua::Value = match register_fn.call(()) {
                Ok(v) => v,
                Err(e) => {
                    locked.remove_hook();
                    return Err(PluginError::LuaError(e.to_string()));
                }
            };
            let contribs_table: mlua::Table = match contribs {
                mlua::Value::Table(t) => t,
                _ => {
                    locked.remove_hook();
                    return Ok(());
                }
            };

            let mut out: Vec<RegEntry> = Vec::new();

            {
                let mut extract = |type_key: &str, handler_key: &str, kind: u8| {
                    if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>(type_key) {
                        for (name, handler_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                            if let Ok(func) = handler_tbl.get::<mlua::Function>(handler_key) {
                                if let Ok(key) = locked.create_registry_value(&func) {
                                    out.push(RegEntry {
                                        name,
                                        key,
                                        kind,
                                        phase: String::new(),
                                        priority: 0,
                                    });
                                }
                            }
                        }
                    }
                };

                extract("node_types", "execute", 0);
                extract("tool_types", "execute", 1);
            }
            if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("llm_codecs") {
                for (name, codec_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                    if let Ok(key) = locked.create_registry_value(&codec_tbl) {
                        out.push(RegEntry {
                            name,
                            key,
                            kind: 2,
                            phase: String::new(),
                            priority: 0,
                        });
                    }
                }
            }
            // Provider authentication implementations: each entry is a
            // table of auth functions (`describe`, `login_start`,
            // `login_poll`, `login_submit`, `refresh`, `resolve`). The
            // host owns the login session and the credential store.
            if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("llm_auths") {
                for (name, auth_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                    if let Ok(key) = locked.create_registry_value(&auth_tbl) {
                        out.push(RegEntry {
                            name,
                            key,
                            kind: 8,
                            phase: String::new(),
                            priority: 0,
                        });
                    }
                }
            }
            {
                let mut extract = |type_key: &str, handler_key: &str, kind: u8| {
                    if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>(type_key) {
                        for (name, handler_tbl) in t.pairs::<String, mlua::Table>().flatten() {
                            if let Ok(func) = handler_tbl.get::<mlua::Function>(handler_key) {
                                if let Ok(key) = locked.create_registry_value(&func) {
                                    out.push(RegEntry {
                                        name,
                                        key,
                                        kind,
                                        phase: String::new(),
                                        priority: 0,
                                    });
                                }
                            }
                        }
                    }
                };

                // Retrieval extensions stay native-only: no analyzer, advisor,
                // encoding, extractor, splitter, selector, postprocessor or
                // judge tables are read here, matching the Wasm declaration.
                // Sync hook handlers are backend-agnostic: a missing `handle`
                // function skips the point, mirroring the lifecycle hook
                // missing semantics.
                extract("event_handlers", "handle", 4);
                extract("hook_handlers", "handle", 9);
            }

            if let Ok(Some(t)) = contribs_table.get::<Option<mlua::Table>>("middleware") {
                for (_, mw_tbl) in t.pairs::<i32, mlua::Table>().flatten() {
                    let phase: String = mw_tbl.get("phase").unwrap_or_default();
                    let priority: i32 = mw_tbl.get("priority").unwrap_or(0);
                    if let Ok(func) = mw_tbl.get::<mlua::Function>("handle") {
                        if let Ok(key) = locked.create_registry_value(&func) {
                            out.push(RegEntry {
                                name: String::new(),
                                key,
                                kind: 6,
                                phase,
                                priority,
                            });
                        }
                    }
                }
            }

            // Tools and tool descriptions are full data contracts: convert
            // each table through the shared JSON bridge and parse the typed
            // model, so parameters, metadata, config, strictness, and timeout
            // fields keep their value. Ergonomic defaults fill only absent
            // keys so minimal scripts stay valid; a malformed entry fails
            // loudly with its index instead of silently dropping fields.
            let mut tools: Vec<wf_types::tool::Tool> = Vec::new();
            if let Ok(Some(tbl)) = contribs_table.get::<Option<mlua::Table>>("tools") {
                for (index, tool_tbl) in tbl.sequence_values::<mlua::Table>().enumerate() {
                    let tool_tbl = match tool_tbl {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    let mut raw = bridge::from_lua_value(mlua::Value::Table(tool_tbl));
                    let Some(map) = raw.as_object_mut() else {
                        return Err(PluginError::InvalidContribution {
                            plugin_id: String::new(),
                            message: format!("invalid tool at index {index}: expected a table"),
                        });
                    };
                    let id = map
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    if id.is_empty() {
                        continue;
                    }
                    map.insert("id".into(), serde_json::Value::String(id.clone()));
                    let name_missing = map
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .map_or(true, str::is_empty);
                    if name_missing {
                        map.insert("name".into(), serde_json::Value::String(id));
                    }
                    map.entry("description")
                        .or_insert_with(|| serde_json::Value::String(String::new()));
                    map.entry("tool_type")
                        .or_insert_with(|| serde_json::Value::String("stateless".into()));
                    let tool: wf_types::tool::Tool = serde_json::from_value(raw).map_err(|e| {
                        PluginError::InvalidContribution {
                            plugin_id: String::new(),
                            message: format!("invalid tool at index {index}: {e}"),
                        }
                    })?;
                    tools.push(tool);
                }
            }
            let mut tool_descriptions: Vec<wf_types::tool_description::ToolDescriptionData> =
                Vec::new();
            if let Ok(Some(tbl)) = contribs_table.get::<Option<mlua::Table>>("tool_descriptions") {
                for (index, desc_tbl) in tbl.sequence_values::<mlua::Table>().enumerate() {
                    let desc_tbl = match desc_tbl {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    let mut raw = bridge::from_lua_value(mlua::Value::Table(desc_tbl));
                    let Some(map) = raw.as_object_mut() else {
                        return Err(PluginError::InvalidContribution {
                            plugin_id: String::new(),
                            message: format!(
                                "invalid tool description at index {index}: expected a table"
                            ),
                        });
                    };
                    let id = map
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    if id.is_empty() {
                        continue;
                    }
                    map.insert("id".into(), serde_json::Value::String(id));
                    map.entry("type")
                        .or_insert_with(|| serde_json::Value::String("tool".into()));
                    map.entry("description")
                        .or_insert_with(|| serde_json::Value::String(String::new()));
                    map.entry("parameters")
                        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                    let description: wf_types::tool_description::ToolDescriptionData =
                        serde_json::from_value(raw).map_err(|e| {
                            PluginError::InvalidContribution {
                                plugin_id: String::new(),
                                message: format!("invalid tool description at index {index}: {e}"),
                            }
                        })?;
                    tool_descriptions.push(description);
                }
            }

            // External integration backends are declarative data: convert
            // each table through the shared JSON bridge and parse it as a
            // backend descriptor. A malformed entry fails loudly with its
            // index instead of silently shifting every prefix check.
            let mut backends: Vec<wf_plugin_sdk::PluginIntegrationBackend> = Vec::new();
            if let Ok(Some(tbl)) = contribs_table.get::<Option<mlua::Table>>("integration_backends")
            {
                for (index, backend_tbl) in tbl.sequence_values::<mlua::Table>().enumerate() {
                    let backend_tbl = match backend_tbl {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    let raw = bridge::from_lua_value(mlua::Value::Table(backend_tbl));
                    let backend: wf_plugin_sdk::PluginIntegrationBackend =
                        serde_json::from_value(raw).map_err(|e| {
                            PluginError::InvalidContribution {
                                plugin_id: String::new(),
                                message: format!(
                                    "invalid integration backend at index {index}: {e}"
                                ),
                            }
                        })?;
                    backends.push(backend);
                }
            }

            locked.remove_hook();
            (out, tools, tool_descriptions, backends)
        };

        for tool in lua_tools {
            crate::manifest::validate_declared_tool(
                &self.manifest.id,
                &self.manifest.permissions,
                &tool,
            )?;
            let id = tool.id.clone();
            registrar.register_tool(&id, tool)?;
        }
        for desc in lua_tool_descriptions {
            let id = desc.id.clone();
            registrar.register_tool_description(&id, desc)?;
        }
        for backend in lua_backends {
            registrar.register_integration_backend(backend)?;
        }
        let mut bindings: Vec<LuaBinding> = Vec::with_capacity(entries.len());
        for e in entries {
            let slot = Arc::new(Mutex::new(e.key));
            bindings.push(LuaBinding {
                id: binding_id(e.kind, &e.name, &e.phase, e.priority),
                slot: slot.clone(),
            });
            match e.kind {
                0 => registrar.register_node_type(
                    &e.name,
                    Arc::new(handlers::LuaNodeHandler {
                        lua: self.lua.clone(),
                        func_key: slot,
                        limits: self.limits,
                    }),
                )?,
                1 => registrar.register_tool_type(
                    &e.name,
                    Arc::new(handlers::LuaToolExecutor {
                        lua: self.lua.clone(),
                        func_key: slot,
                        limits: self.limits,
                        runtime_config: self.runtime_config.clone(),
                    }),
                )?,
                2 => registrar.register_llm_provider(
                    &e.name,
                    Arc::new(codec::LuaLlmCodec {
                        lua: self.lua.clone(),
                        table_key: slot,
                        limits: self.limits,
                    }),
                )?,
                8 => registrar.register_llm_auth(
                    &e.name,
                    Arc::new(codec::LuaLlmAuth {
                        lua: self.lua.clone(),
                        table_key: slot,
                        limits: self.limits,
                    }),
                )?,
                4 => registrar.register_event_handler(
                    &e.name,
                    Arc::new(handlers::LuaEventHandler {
                        lua: self.lua.clone(),
                        func_key: slot,
                        limits: self.limits,
                        runtime_config: self.runtime_config.clone(),
                    }),
                )?,
                9 => registrar.register_hook_handler(
                    &e.name,
                    Arc::new(handlers::LuaHookHandler {
                        lua: self.lua.clone(),
                        func_key: slot,
                        limits: self.limits,
                    }),
                )?,
                6 => registrar.register_middleware(
                    MiddlewarePhase::from(e.phase.as_str()),
                    e.priority,
                    Arc::new(handlers::LuaMiddlewareHandler {
                        lua: self.lua.clone(),
                        func_key: slot,
                        limits: self.limits,
                    }),
                )?,
                _ => {}
            }
        }
        *wf_common::lock::lock_ok(self.bindings.lock()) = bindings;
        crate::manifest::register_manifest_tools(&self.manifest, registrar)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wf_plugin_sdk::PluginNodeHandler;

    const REBIND_SCRIPT: &str = r#"
plugin = {}
function plugin.on_load(ctx)
  plugin.cached = ctx.config.tag
end
function plugin.register_contributions()
  return {
    node_types = {
      echo = {
        execute = function(ctx)
          return { outputs = { tag = plugin.cached, id = ctx.node_id } }
        end,
      },
    },
  }
end
"#;

    #[tokio::test]
    async fn state_rebuild_rebinds_callbacks_and_replays_on_load() {
        let script = Arc::new(REBIND_SCRIPT.to_string());
        let state = pool::create_state(REBIND_SCRIPT).expect("state builds");
        let lua = Arc::new(Mutex::new(state));
        let slot: Arc<Mutex<mlua::RegistryKey>> = {
            let guard = lua.lock().unwrap();
            let table: mlua::Table = guard.globals().get("plugin").unwrap();
            let register: mlua::Function = table.get("register_contributions").unwrap();
            let contribs: mlua::Table = register.call(()).unwrap();
            let node_types: mlua::Table = contribs.get("node_types").unwrap();
            let echo: mlua::Table = node_types.get("echo").unwrap();
            let execute: mlua::Function = echo.get("execute").unwrap();
            Arc::new(Mutex::new(guard.create_registry_value(execute).unwrap()))
        };
        let bindings = Arc::new(Mutex::new(vec![LuaBinding {
            id: binding_id(0, "echo", "", 0),
            slot: slot.clone(),
        }]));
        let limits = pool::LuaExecutionLimits::default();
        LuaPlugin::reload_state(
            &lua,
            &script,
            limits,
            &bindings,
            Some(("p1".to_string(), serde_json::json!({ "tag": "fresh" }))),
        );
        let handler = handlers::LuaNodeHandler {
            lua: lua.clone(),
            func_key: slot,
            limits,
        };
        let result = handler
            .execute(crate::contributions::PluginExecutionContext {
                node_id: "n1".into(),
                inputs: serde_json::Value::Null,
                config: serde_json::Value::Null,
            })
            .await
            .expect("rebound handler must run on the fresh state");
        assert_eq!(
            result.outputs,
            serde_json::json!({ "tag": "fresh", "id": "n1" })
        );
    }
}
