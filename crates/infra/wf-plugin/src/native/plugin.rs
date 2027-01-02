use std::ffi::CString;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use wf_plugin_sdk::HandlerKind;
use wf_types::MiddlewarePhase;

use crate::context::PluginContext;
use crate::contributions::registrar::ContributionRegistrar;
use crate::contributions::types::*;
use crate::error::{PluginError, PluginResult};
use crate::manifest::PluginManifest;
use crate::native::abi::{
    load_abi_info, ptr_to_string, ContributionRegistrarC, DispatchFn, PluginAbiResult,
    PluginContextC,
};
use crate::plugin::Plugin;

pub struct NativePlugin {
    manifest: PluginManifest,
    _lib: Arc<libloading::Library>,
    abi: PluginAbiResult,
    /// Latest plugin runtime configuration (from `on_load`, `on_activate`,
    /// or `on_config_change`); tool and event adapters copy it into their
    /// dispatch payloads because the host bridge only carries `args`/`data`.
    runtime_config: Arc<RwLock<Value>>,
    /// Per-call dispatch timeout in milliseconds; 0 disables the timeout
    /// while still keeping FFI calls off async worker threads.
    dispatch_timeout_ms: u64,
}

impl NativePlugin {
    pub fn new(manifest: PluginManifest, lib: libloading::Library) -> PluginResult<Self> {
        Self::with_dispatch_timeout(manifest, lib, 0)
    }

    pub fn with_dispatch_timeout(
        manifest: PluginManifest,
        lib: libloading::Library,
        dispatch_timeout_ms: u64,
    ) -> PluginResult<Self> {
        let abi = load_abi_info(&lib)?;
        let loaded_manifest: PluginManifest =
            toml::from_str(&String::from_utf8_lossy(&abi.manifest_bytes))
                .map_err(|e| PluginError::NativeError(format!("manifest parse: {}", e)))?;

        if manifest.id != loaded_manifest.id {
            return Err(PluginError::NativeError(format!(
                "manifest id mismatch: '{}' vs '{}'",
                manifest.id, loaded_manifest.id
            )));
        }

        Ok(Self {
            manifest,
            _lib: Arc::new(lib),
            abi,
            runtime_config: Arc::new(RwLock::new(Value::Null)),
            dispatch_timeout_ms,
        })
    }

    fn remember_config(&self, config: &Value) {
        wf_common::lock::write_ok(self.runtime_config.write()).clone_from(config);
    }
}

#[async_trait]
impl Plugin for NativePlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    async fn on_load(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.remember_config(&ctx.config);
        call_hook_fn(self.abi.on_load, self.abi.negotiated_abi_version, ctx)
    }

    async fn on_unload(&self, ctx: &PluginContext) -> PluginResult<()> {
        call_hook_fn(self.abi.on_unload, self.abi.negotiated_abi_version, ctx)
    }

    async fn on_activate(&self, ctx: &PluginContext) -> PluginResult<()> {
        self.remember_config(&ctx.config);
        call_hook_fn(self.abi.on_activate, self.abi.negotiated_abi_version, ctx)
    }

    async fn on_deactivate(&self, ctx: &PluginContext) -> PluginResult<()> {
        call_hook_fn(self.abi.on_deactivate, self.abi.negotiated_abi_version, ctx)
    }

    async fn on_config_change(&self, config: &serde_json::Value) -> PluginResult<()> {
        self.remember_config(config);
        call_config_hook_fn(
            self.abi.on_config_change,
            self.abi.negotiated_abi_version,
            self.manifest.id.as_str(),
            config,
        )
    }

    fn register_contributions(
        &self,
        registrar: &mut dyn ContributionRegistrar,
    ) -> PluginResult<()> {
        let func = match self.abi.register_contributions {
            Some(f) => f,
            None => return Ok(()),
        };

        let dispatch = self.abi.dispatch_handler;

        let registrar_with_dispatch = RegistrarWithDispatch {
            registrar,
            dispatch,
            runtime_config: self.runtime_config.clone(),
            first_error: None,
            plugin_id: self.manifest.id.clone(),
            dispatch_timeout_ms: self.dispatch_timeout_ms,
        };
        let boxed = Box::new(registrar_with_dispatch);
        let context_ptr = Box::into_raw(boxed) as *mut std::ffi::c_void;

        let c_registrar = ContributionRegistrarC {
            abi_version: self.abi.negotiated_abi_version,
            context: context_ptr,
            register_node_type: Some(ffi_register_node_type),
            register_tool_type: Some(ffi_register_tool_type),
            register_llm_provider: Some(ffi_register_llm_provider),
            register_llm_auth: Some(ffi_register_llm_auth),
            register_event_handler: Some(ffi_register_event_handler),
            register_middleware: Some(ffi_register_middleware),
            register_tool: Some(ffi_register_tool),
            register_tool_description: Some(ffi_register_tool_description),
            register_cli_command: Some(ffi_register_cli_command),
            register_completion_source: Some(ffi_register_completion_source),
            register_setting_field: Some(ffi_register_setting_field),
            register_tool_summary: Some(ffi_register_tool_summary),
            register_markdown_rule: Some(ffi_register_markdown_rule),
            register_llm_images: Some(ffi_register_llm_images),
            register_llm_provider_definition: Some(ffi_register_llm_provider_definition),
            register_workflow: Some(ffi_register_workflow),
            register_prompt: Some(ffi_register_prompt),
            register_fragment: Some(ffi_register_fragment),
            register_agent_template: Some(ffi_register_agent_template),
            register_node_template: Some(ffi_register_node_template),
            register_trigger: Some(ffi_register_trigger),
            register_text_analyzer: Some(ffi_register_text_analyzer),
            register_vector_encoding: Some(ffi_register_vector_encoding),
            register_metadata_extractor: Some(ffi_register_metadata_extractor),
            register_chunk_splitter: Some(ffi_register_chunk_splitter),
            register_route_selector: Some(ffi_register_route_selector),
            register_postprocessor: Some(ffi_register_postprocessor),
            register_eval_judge: Some(ffi_register_eval_judge),
            register_hook_handler: Some(ffi_register_hook_handler),
            register_integration_backend: Some(ffi_register_integration_backend),
            register_ui_slot: Some(ffi_register_ui_slot),
            register_workspace_directory: Some(ffi_register_workspace_directory),
        };

        let result =
            func(&c_registrar as *const ContributionRegistrarC as *mut ContributionRegistrarC);
        let first_error = unsafe {
            let owned = Box::from_raw(context_ptr as *mut RegistrarWithDispatch);
            owned.first_error
        };
        if result != 0 {
            return Err(PluginError::NativeError(format!(
                "wf_plugin_register_contributions returned non-zero: {result}"
            )));
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        // Manifest-declared tools land through the same registry path so
        // guests without new FFI symbols still contribute definitions.
        crate::manifest::register_manifest_tools(&self.manifest, registrar)?;
        Ok(())
    }
}

struct RegistrarWithDispatch<'a> {
    registrar: &'a mut dyn ContributionRegistrar,
    dispatch: Option<DispatchFn>,
    /// Runtime configuration snapshot shared with the owning `NativePlugin`
    /// so tool and event adapters registered during this call can attach it
    /// to their dispatch payloads.
    runtime_config: Arc<RwLock<Value>>,
    /// First contribution registration failure observed across the FFI
    /// calls of one `register_contributions` invocation. The C ABI reports
    /// per-call status codes, so the error is captured here and surfaced
    /// to the engine once the guest returns.
    first_error: Option<PluginError>,
    /// Owning plugin id, used to attribute dispatch timeouts.
    plugin_id: String,
    /// Per-call dispatch timeout in milliseconds; 0 disables the timeout.
    dispatch_timeout_ms: u64,
}

impl RegistrarWithDispatch<'_> {
    fn record(&mut self, result: PluginResult<()>) -> i32 {
        match result {
            Ok(()) => 0,
            Err(e) => {
                if self.first_error.is_none() {
                    self.first_error = Some(e);
                }
                2
            }
        }
    }
}

unsafe fn registrar_from_ctx(
    ctx: *mut std::ffi::c_void,
) -> &'static mut RegistrarWithDispatch<'static> {
    &mut *(ctx as *mut RegistrarWithDispatch)
}

fn call_config_hook_fn(
    hook: Option<extern "C" fn(*const PluginContextC) -> i32>,
    abi_version: u32,
    plugin_id: &str,
    config: &serde_json::Value,
) -> PluginResult<()> {
    match hook {
        None => Ok(()),
        Some(func) => {
            let config_json = serde_json::to_string(config).unwrap_or_else(|_| "{}".to_string());
            let plugin_id_c = CString::new(plugin_id)
                .map_err(|e| PluginError::NativeError(format!("CString error: {}", e)))?;
            let config_c = CString::new(config_json)
                .map_err(|e| PluginError::NativeError(format!("CString error: {}", e)))?;
            let c_ctx = PluginContextC {
                abi_version,
                plugin_id: plugin_id_c.as_ptr(),
                config_json: config_c.as_ptr(),
            };
            let result = func(&c_ctx as *const PluginContextC);
            if result != 0 {
                return Err(PluginError::NativeError(format!(
                    "on_config_change returned {}",
                    result
                )));
            }
            Ok(())
        }
    }
}

fn call_hook_fn(
    hook: Option<extern "C" fn(*const PluginContextC) -> i32>,
    abi_version: u32,
    ctx: &PluginContext,
) -> PluginResult<()> {
    match hook {
        None => Ok(()),
        Some(func) => {
            let config_json =
                serde_json::to_string(&ctx.config).unwrap_or_else(|_| "{}".to_string());
            let plugin_id_c = CString::new(ctx.plugin_id.as_str())
                .map_err(|e| PluginError::NativeError(format!("CString error: {}", e)))?;
            let config_c = CString::new(config_json)
                .map_err(|e| PluginError::NativeError(format!("CString error: {}", e)))?;

            let c_ctx = PluginContextC {
                abi_version,
                plugin_id: plugin_id_c.as_ptr(),
                config_json: config_c.as_ptr(),
            };

            let result = func(&c_ctx as *const PluginContextC);
            if result != 0 {
                return Err(PluginError::NativeError(format!(
                    "hook returned {}",
                    result
                )));
            }
            Ok(())
        }
    }
}

/// Maximum codec dispatch output buffer after expansion retries.
const DISPATCH_MAX_BYTES: usize = 4 * 1024 * 1024;

fn dispatch_call(
    dispatch: Option<DispatchFn>,
    handler_type: &str,
    handler_name: &str,
    input_json: &str,
) -> PluginResult<Vec<u8>> {
    let func = match dispatch {
        Some(f) => f,
        None => {
            return Err(PluginError::NativeError(format!(
                "native plugin '{handler_name}' does not export wf_plugin_dispatch_handler"
            )))
        }
    };

    let c_type = CString::new(handler_type)
        .map_err(|e| PluginError::NativeError(format!("CString error: {e}")))?;
    let c_name = CString::new(handler_name)
        .map_err(|e| PluginError::NativeError(format!("CString error: {e}")))?;
    let c_input = CString::new(input_json)
        .map_err(|e| PluginError::NativeError(format!("CString error: {e}")))?;

    // Output buffer with expansion retry: the guest reports `2` with the
    // required size in `written` when the buffer is too small, so grow and
    // retry instead of truncating structured codec payloads.
    let mut capacity: usize = 65536;
    loop {
        let mut buf: Vec<u8> = vec![0u8; capacity];
        let mut written: usize = buf.len();

        let result = func(
            c_type.as_ptr(),
            c_name.as_ptr(),
            c_input.as_ptr(),
            buf.as_mut_ptr(),
            &mut written as *mut usize,
        );

        if result == 2 {
            // Guest needs `written` bytes; grow (at least double for
            // races) and retry up to the cap.
            let needed = written.max(capacity.saturating_mul(2));
            if needed > DISPATCH_MAX_BYTES {
                return Err(PluginError::NativeError(format!(
                    "dispatch '{handler_type}' for '{handler_name}' exceeds {DISPATCH_MAX_BYTES} bytes"
                )));
            }
            capacity = needed;
            continue;
        }
        if result != 0 {
            return Err(PluginError::NativeError(format!(
                "dispatch '{handler_type}' failed for '{handler_name}'"
            )));
        }

        buf.truncate(written.min(buf.len()));
        return Ok(buf);
    }
}

/// Run a blocking native dispatch on the blocking pool. The guest call may
/// block indefinitely, so it must never run on an async worker thread. When
/// `timeout_ms` is non-zero the caller is released with `Timeout` after the
/// deadline; the underlying blocking thread cannot be killed and finishes
/// naturally (native plugins are trusted first-party code by policy).
async fn dispatch_call_async(
    plugin_id: String,
    dispatch: Option<DispatchFn>,
    handler_type: &'static str,
    handler_name: String,
    input_json: String,
    timeout_ms: u64,
) -> PluginResult<Vec<u8>> {
    let task = tokio::task::spawn_blocking(move || {
        dispatch_call(dispatch, handler_type, &handler_name, &input_json)
    });
    if timeout_ms == 0 {
        return task
            .await
            .map_err(|e| PluginError::NativeError(format!("native dispatch task failed: {e}")))?;
    }
    match tokio::time::timeout(Duration::from_millis(timeout_ms), task).await {
        Ok(joined) => joined
            .map_err(|e| PluginError::NativeError(format!("native dispatch task failed: {e}")))?,
        Err(_) => Err(PluginError::Timeout { plugin_id }),
    }
}

// ============================================================
// FFI registration stubs — pass dispatch function to handlers
// ============================================================

extern "C" fn ffi_register_node_type(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_node_type(
        &name_str.clone(),
        Arc::new(NativeNodeHandler {
            type_name: name_str,
            dispatch,
            plugin_id: registrar_ctx.plugin_id.clone(),
            dispatch_timeout_ms: registrar_ctx.dispatch_timeout_ms,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_tool_type(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_tool_type(
        &name_str.clone(),
        Arc::new(NativeToolExecutor {
            type_name: name_str,
            dispatch,
            runtime_config: registrar_ctx.runtime_config.clone(),
            plugin_id: registrar_ctx.plugin_id.clone(),
            dispatch_timeout_ms: registrar_ctx.dispatch_timeout_ms,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_llm_provider(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_llm_provider(
        &name_str.clone(),
        Arc::new(NativeLlmCodec {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_llm_auth(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_llm_auth(
        &name_str.clone(),
        Arc::new(NativeLlmAuth {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_event_handler(
    ctx_ptr: *mut std::ffi::c_void,
    event_type: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || event_type.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let event_str = unsafe { ptr_to_string(event_type) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_event_handler(
        &event_str.clone(),
        Arc::new(NativeEventHandler {
            event_type: event_str,
            dispatch,
            runtime_config: registrar_ctx.runtime_config.clone(),
            plugin_id: registrar_ctx.plugin_id.clone(),
            dispatch_timeout_ms: registrar_ctx.dispatch_timeout_ms,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_middleware(
    ctx_ptr: *mut std::ffi::c_void,
    phase: *const std::os::raw::c_char,
    priority: i32,
) -> i32 {
    if ctx_ptr.is_null() || phase.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let phase_str = unsafe { ptr_to_string(phase) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_middleware(
        MiddlewarePhase::from(phase_str.as_str()),
        priority,
        Arc::new(NativeMiddlewareHandler {
            phase: phase_str,
            dispatch,
            plugin_id: registrar_ctx.plugin_id.clone(),
            dispatch_timeout_ms: registrar_ctx.dispatch_timeout_ms,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_tool(
    ctx_ptr: *mut std::ffi::c_void,
    tool_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || tool_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(tool_json) };
    let parsed: Result<wf_types::tool::Tool, _> = serde_json::from_str(&raw);
    let tool = match parsed {
        Ok(t) => t,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid tool JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = tool.id.clone();
    let result = registrar_ctx.registrar.register_tool(&id, tool);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_tool_description(
    ctx_ptr: *mut std::ffi::c_void,
    description_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || description_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(description_json) };
    let parsed: Result<wf_types::tool_description::ToolDescriptionData, _> =
        serde_json::from_str(&raw);
    let description = match parsed {
        Ok(d) => d,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid tool-description JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = description.id.clone();
    let result = registrar_ctx
        .registrar
        .register_tool_description(&id, description);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_cli_command(
    ctx_ptr: *mut std::ffi::c_void,
    command_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || command_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(command_json) };
    let parsed: Result<PluginCliCommand, _> = serde_json::from_str(&raw);
    let command = match parsed {
        Ok(c) => c,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid cli-command JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_cli_command(command);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_completion_source(
    ctx_ptr: *mut std::ffi::c_void,
    source_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || source_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(source_json) };
    let parsed: Result<PluginCompletionSource, _> = serde_json::from_str(&raw);
    let source = match parsed {
        Ok(s) => s,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid completion-source JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_completion_provider(source);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_setting_field(
    ctx_ptr: *mut std::ffi::c_void,
    field_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || field_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(field_json) };
    let parsed: Result<PluginSettingField, _> = serde_json::from_str(&raw);
    let field = match parsed {
        Ok(f) => f,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid setting-field JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_setting_field(field);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_tool_summary(
    ctx_ptr: *mut std::ffi::c_void,
    summary_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || summary_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(summary_json) };
    let parsed: Result<PluginToolSummary, _> = serde_json::from_str(&raw);
    let summary = match parsed {
        Ok(s) => s,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid tool-summary JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_tool_summary(summary);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_markdown_rule(
    ctx_ptr: *mut std::ffi::c_void,
    rule_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || rule_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(rule_json) };
    let parsed: Result<PluginMarkdownRule, _> = serde_json::from_str(&raw);
    let rule = match parsed {
        Ok(r) => r,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid markdown-rule JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_markdown_transformer(rule);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_llm_images(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_llm_images(
        &name_str.clone(),
        Arc::new(NativeLlmImages {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_llm_provider_definition(
    ctx_ptr: *mut std::ffi::c_void,
    definition_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || definition_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(definition_json) };
    let parsed: Result<wf_types::llm::LlmProviderDefinition, _> = serde_json::from_str(&raw);
    let definition = match parsed {
        Ok(d) => d,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid llm-provider-definition JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx
        .registrar
        .register_llm_provider_definition(definition);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_workflow(
    ctx_ptr: *mut std::ffi::c_void,
    workflow_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || workflow_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(workflow_json) };
    let parsed: Result<wf_types::workflow::WorkflowTemplate, _> = serde_json::from_str(&raw);
    let workflow = match parsed {
        Ok(w) => w,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid workflow JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = workflow.id.to_string();
    let result = registrar_ctx.registrar.register_workflow(&id, workflow);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_prompt(
    ctx_ptr: *mut std::ffi::c_void,
    prompt_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || prompt_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(prompt_json) };
    let parsed: Result<wf_types::Template, _> = serde_json::from_str(&raw);
    let prompt = match parsed {
        Ok(p) => p,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid prompt JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = prompt.id.to_string();
    let result = registrar_ctx.registrar.register_prompt(&id, prompt);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_fragment(
    ctx_ptr: *mut std::ffi::c_void,
    fragment_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || fragment_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(fragment_json) };
    let parsed: Result<wf_types::SystemPromptFragment, _> = serde_json::from_str(&raw);
    let fragment = match parsed {
        Ok(f) => f,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid fragment JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = fragment.id.clone();
    let result = registrar_ctx.registrar.register_fragment(&id, fragment);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_agent_template(
    ctx_ptr: *mut std::ffi::c_void,
    agent_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || agent_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(agent_json) };
    let parsed: Result<wf_types::agent::AgentTemplate, _> = serde_json::from_str(&raw);
    let agent = match parsed {
        Ok(a) => a,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid agent-template JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = agent.id.to_string();
    let result = registrar_ctx.registrar.register_agent_template(&id, agent);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_node_template(
    ctx_ptr: *mut std::ffi::c_void,
    node_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || node_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(node_json) };
    let parsed: Result<wf_types::workflow::NodeTemplate, _> = serde_json::from_str(&raw);
    let node = match parsed {
        Ok(n) => n,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid node-template JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = node.id.to_string();
    let result = registrar_ctx.registrar.register_node_template(&id, node);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_trigger(
    ctx_ptr: *mut std::ffi::c_void,
    trigger_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || trigger_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(trigger_json) };
    let parsed: Result<wf_types::trigger::TriggerTemplate, _> = serde_json::from_str(&raw);
    let trigger = match parsed {
        Ok(t) => t,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid trigger JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let id = trigger.name.clone();
    let result = registrar_ctx.registrar.register_trigger(&id, trigger);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_text_analyzer(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_text_analyzer(
        &name_str.clone(),
        Arc::new(NativeTextAnalyzer {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_vector_encoding(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_vector_encoding(
        &name_str.clone(),
        Arc::new(NativeVectorEncoding {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_metadata_extractor(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_metadata_extractor(
        &name_str.clone(),
        Arc::new(NativeMetadataExtractor {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_chunk_splitter(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_chunk_splitter(
        &name_str.clone(),
        Arc::new(NativeChunkSplitter {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_route_selector(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_route_selector(
        &name_str.clone(),
        Arc::new(NativeRouteSelector {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_postprocessor(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_postprocessor(
        &name_str.clone(),
        Arc::new(NativePostprocessor {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_eval_judge(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_eval_judge(
        &name_str.clone(),
        Arc::new(NativeEvalJudge {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_hook_handler(
    ctx_ptr: *mut std::ffi::c_void,
    name: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || name.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let name_str = unsafe { ptr_to_string(name) };
    let dispatch = registrar_ctx.dispatch;
    let result = registrar_ctx.registrar.register_hook_handler(
        &name_str.clone(),
        Arc::new(NativeHookHandler {
            name: name_str,
            dispatch,
        }),
    );
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_integration_backend(
    ctx_ptr: *mut std::ffi::c_void,
    backend_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || backend_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(backend_json) };
    let parsed: Result<PluginIntegrationBackend, _> = serde_json::from_str(&raw);
    let backend = match parsed {
        Ok(b) => b,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid integration backend JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx
        .registrar
        .register_integration_backend(backend);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_ui_slot(
    ctx_ptr: *mut std::ffi::c_void,
    slot_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || slot_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(slot_json) };
    let parsed: Result<PluginSlotContribution, _> = serde_json::from_str(&raw);
    let slot = match parsed {
        Ok(s) => s,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid ui-slot JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx.registrar.register_ui_slot(slot);
    registrar_ctx.record(result)
}

extern "C" fn ffi_register_workspace_directory(
    ctx_ptr: *mut std::ffi::c_void,
    directory_json: *const std::os::raw::c_char,
) -> i32 {
    if ctx_ptr.is_null() || directory_json.is_null() {
        return 1;
    }
    let registrar_ctx = unsafe { registrar_from_ctx(ctx_ptr) };
    let raw = unsafe { ptr_to_string(directory_json) };
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&raw);
    let declaration = match parsed {
        Ok(v) => v,
        Err(e) => {
            let result = Err(PluginError::InvalidContribution {
                plugin_id: String::new(),
                message: format!("invalid workspace directory JSON: {e}"),
            });
            return registrar_ctx.record(result);
        }
    };
    let result = registrar_ctx
        .registrar
        .register_workspace_directory(declaration);
    registrar_ctx.record(result)
}

// ============================================================
// Handler structs with dispatch
// ============================================================

pub struct NativeNodeHandler {
    type_name: String,
    dispatch: Option<DispatchFn>,
    plugin_id: String,
    dispatch_timeout_ms: u64,
}

pub struct NativeToolExecutor {
    type_name: String,
    dispatch: Option<DispatchFn>,
    runtime_config: Arc<RwLock<Value>>,
    plugin_id: String,
    dispatch_timeout_ms: u64,
}

pub struct NativeLlmCodec {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl NativeLlmCodec {
    /// Structured codec round-trip over the dispatch channel: the op
    /// selects the codec function (`build_request`, `parse_response`,
    /// ...) and the JSON input carries the structured arguments. The
    /// guest answers with JSON decoded into `T`.
    fn roundtrip<T: serde::de::DeserializeOwned>(&self, op: &str, input: Value) -> PluginResult<T> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize codec input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::LlmCodec.as_str(),
            &format!("{}/{op}", self.name),
            &input_json,
        )?;
        serde_json::from_slice::<T>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize codec {op}: {e}")))
    }
}

impl PluginLlmCodec for NativeLlmCodec {
    fn build_request(&self, request: Value, profile: Value) -> PluginResult<CodecHttpRequest> {
        self.roundtrip(
            "build_request",
            serde_json::json!({"request": request, "profile": profile}),
        )
    }

    fn parse_response(&self, body: &str, request: Value) -> PluginResult<Value> {
        self.roundtrip(
            "parse_response",
            serde_json::json!({"body": body, "request": request}),
        )
    }

    fn parse_stream_chunk(&self, chunk: &str) -> PluginResult<Option<Value>> {
        self.roundtrip("parse_stream_chunk", serde_json::json!({"chunk": chunk}))
    }

    fn convert_tools(&self, tools: Value) -> PluginResult<Value> {
        self.roundtrip("convert_tools", serde_json::json!({"tools": tools}))
    }

    fn parse_tool_calls(&self, result: Value) -> PluginResult<Value> {
        self.roundtrip("parse_tool_calls", serde_json::json!({"result": result}))
    }

    fn build_count_tokens_request(
        &self,
        request: Value,
        profile: Value,
    ) -> PluginResult<Option<CodecHttpRequest>> {
        self.roundtrip(
            "build_count_tokens_request",
            serde_json::json!({"request": request, "profile": profile}),
        )
    }

    fn parse_count_tokens_response(&self, body: Value) -> PluginResult<u32> {
        self.roundtrip(
            "parse_count_tokens_response",
            serde_json::json!({"body": body}),
        )
    }
}

pub struct NativeLlmAuth {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl NativeLlmAuth {
    /// Structured auth round-trip over the dispatch channel: the op
    /// selects the auth function (`describe`, `login_start`, ...) and the
    /// JSON input carries the structured arguments.
    fn roundtrip<T: serde::de::DeserializeOwned>(&self, op: &str, input: Value) -> PluginResult<T> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize auth input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::LlmAuth.as_str(),
            &format!("{}/{op}", self.name),
            &input_json,
        )?;
        serde_json::from_slice::<T>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize auth {op}: {e}")))
    }
}

impl PluginLlmAuth for NativeLlmAuth {
    fn describe(&self) -> PluginResult<AuthDescriptor> {
        self.roundtrip("describe", serde_json::json!({}))
    }

    fn login_start(&self, config: Value) -> PluginResult<PluginLoginChallenge> {
        self.roundtrip("login_start", serde_json::json!({"config": config}))
    }

    fn login_poll(&self, session: Value) -> PluginResult<PluginLoginStep> {
        self.roundtrip("login_poll", serde_json::json!({"session": session}))
    }

    fn login_submit(&self, session: Value, input: String) -> PluginResult<PluginLoginStep> {
        self.roundtrip(
            "login_submit",
            serde_json::json!({"session": session, "input": input}),
        )
    }

    fn refresh(&self, credential: Value) -> PluginResult<Value> {
        self.roundtrip("refresh", serde_json::json!({"credential": credential}))
    }

    fn resolve(&self, credential: Value) -> PluginResult<Value> {
        self.roundtrip("resolve", serde_json::json!({"credential": credential}))
    }
}

pub struct NativeEventHandler {
    event_type: String,
    dispatch: Option<DispatchFn>,
    runtime_config: Arc<RwLock<Value>>,
    plugin_id: String,
    dispatch_timeout_ms: u64,
}

pub struct NativeMiddlewareHandler {
    phase: String,
    dispatch: Option<DispatchFn>,
    plugin_id: String,
    dispatch_timeout_ms: u64,
}

#[async_trait]
impl PluginNodeHandler for NativeNodeHandler {
    async fn execute(&self, ctx: PluginExecutionContext) -> PluginResult<PluginNodeResult> {
        let input_json = serde_json::to_string(&ctx)
            .map_err(|e| PluginError::NativeError(format!("serialize ctx: {}", e)))?;
        let output = dispatch_call_async(
            self.plugin_id.clone(),
            self.dispatch,
            HandlerKind::Node.as_str(),
            self.type_name.clone(),
            input_json,
            self.dispatch_timeout_ms,
        )
        .await?;
        serde_json::from_slice::<PluginNodeResult>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize result: {}", e)))
    }
}

#[async_trait]
impl PluginToolExecutor for NativeToolExecutor {
    async fn execute(&self, ctx: PluginToolContext) -> PluginResult<PluginToolResult> {
        let mut ctx = ctx;
        ctx.config = wf_common::lock::read_ok(self.runtime_config.read()).clone();
        let input_json = serde_json::to_string(&ctx)
            .map_err(|e| PluginError::NativeError(format!("serialize ctx: {}", e)))?;
        let output = dispatch_call_async(
            self.plugin_id.clone(),
            self.dispatch,
            HandlerKind::Tool.as_str(),
            self.type_name.clone(),
            input_json,
            self.dispatch_timeout_ms,
        )
        .await?;
        serde_json::from_slice::<PluginToolResult>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize result: {}", e)))
    }
}

#[async_trait]
impl PluginEventHandler for NativeEventHandler {
    async fn handle(&self, event: PluginEventData) -> PluginResult<()> {
        let mut event = event;
        event.config = wf_common::lock::read_ok(self.runtime_config.read()).clone();
        let input_json = serde_json::to_string(&event)
            .map_err(|e| PluginError::NativeError(format!("serialize event: {}", e)))?;
        dispatch_call_async(
            self.plugin_id.clone(),
            self.dispatch,
            HandlerKind::Event.as_str(),
            self.event_type.clone(),
            input_json,
            self.dispatch_timeout_ms,
        )
        .await?;
        Ok(())
    }
}

#[async_trait]
impl PluginMiddlewareHandler for NativeMiddlewareHandler {
    async fn handle(&self, context: Value, next: NextFn) -> PluginResult<Value> {
        let ctx_json = serde_json::to_string(&context)
            .map_err(|e| PluginError::NativeError(format!("serialize context: {}", e)))?;
        let output = dispatch_call_async(
            self.plugin_id.clone(),
            self.dispatch,
            HandlerKind::Middleware.as_str(),
            self.phase.clone(),
            ctx_json,
            self.dispatch_timeout_ms,
        )
        .await?;
        // Middleware answers with a boolean (legacy) or a `{proceed,
        // context}` envelope; the rewritten context threads downstream.
        let response: Value = serde_json::from_slice(&output).unwrap_or(Value::Null);
        let outcome = parse_middleware_outcome(&response, &context);
        if outcome.proceed {
            next(outcome.context).await
        } else {
            Ok(outcome.context)
        }
    }
}

pub struct NativeLlmImages {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginLlmImages for NativeLlmImages {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn generate_images(
        &self,
        context: Value,
        prompt: String,
        options: Value,
    ) -> PluginResult<Value> {
        let input = serde_json::json!({
            "context": context,
            "prompt": prompt,
            "options": options,
        });
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize images input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::LlmImages.as_str(),
            &format!("{}/generate_images", self.name),
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize images output: {e}")))
    }
}

pub struct NativeTextAnalyzer {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginTextAnalyzer for NativeTextAnalyzer {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn analyze(&self, text: String) -> PluginResult<Vec<String>> {
        let input_json = serde_json::to_string(&serde_json::json!({ "text": text }))
            .map_err(|e| PluginError::NativeError(format!("serialize analyzer input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::TextAnalyzer.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Vec<String>>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize analyzer output: {e}")))
    }
}

pub struct NativeVectorEncoding {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginVectorEncoding for NativeVectorEncoding {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn encode(&self, text: String, options: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&serde_json::json!({
            "text": text,
            "options": options,
        }))
        .map_err(|e| PluginError::NativeError(format!("serialize encoding input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::VectorEncoding.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize encoding output: {e}")))
    }
}

pub struct NativeMetadataExtractor {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginMetadataExtractor for NativeMetadataExtractor {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn extract(&self, text: String, options: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&serde_json::json!({
            "text": text,
            "options": options,
        }))
        .map_err(|e| PluginError::NativeError(format!("serialize extractor input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::MetadataExtractor.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize extractor output: {e}")))
    }
}

pub struct NativeChunkSplitter {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginChunkSplitter for NativeChunkSplitter {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn split(&self, text: String, options: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&serde_json::json!({
            "text": text,
            "options": options,
        }))
        .map_err(|e| PluginError::NativeError(format!("serialize splitter input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::ChunkSplitter.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize splitter output: {e}")))
    }
}

pub struct NativeRouteSelector {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginRouteSelector for NativeRouteSelector {
    fn select(&self, input: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize selector input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::RouteSelector.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize selector output: {e}")))
    }
}

pub struct NativePostprocessor {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginPostprocessor for NativePostprocessor {
    fn process(&self, input: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize postprocessor input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::Postprocessor.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize postprocessor output: {e}")))
    }
}

pub struct NativeEvalJudge {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginEvalJudge for NativeEvalJudge {
    fn judge(&self, input: Value) -> PluginResult<Value> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize judge input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::EvalJudge.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize judge output: {e}")))
    }
}

pub struct NativeHookHandler {
    name: String,
    dispatch: Option<DispatchFn>,
}

impl PluginHookHandler for NativeHookHandler {
    fn handle(&self, data: Value, snapshot: Option<Value>) -> PluginResult<Value> {
        let input = serde_json::json!({
            "data": data,
            "snapshot": snapshot.unwrap_or(Value::Null),
        });
        let input_json = serde_json::to_string(&input)
            .map_err(|e| PluginError::NativeError(format!("serialize hook input: {e}")))?;
        let output = dispatch_call(
            self.dispatch,
            HandlerKind::Hook.as_str(),
            &self.name,
            &input_json,
        )?;
        serde_json::from_slice::<Value>(&output)
            .map_err(|e| PluginError::NativeError(format!("deserialize hook output: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn slow_dispatch(
        _handler_type: *const std::os::raw::c_char,
        _handler_name: *const std::os::raw::c_char,
        _input_json: *const std::os::raw::c_char,
        _output_buf: *mut u8,
        _output_len: *mut usize,
    ) -> i32 {
        std::thread::sleep(Duration::from_millis(500));
        0
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn async_dispatch_times_out_without_blocking_worker() {
        let result = dispatch_call_async(
            "slow-plugin".to_string(),
            Some(slow_dispatch as DispatchFn),
            HandlerKind::Node.as_str(),
            "slow".to_string(),
            "{}".to_string(),
            10,
        )
        .await;
        assert!(
            matches!(result, Err(PluginError::Timeout { .. })),
            "expected timeout, got {result:?}"
        );
    }
}
