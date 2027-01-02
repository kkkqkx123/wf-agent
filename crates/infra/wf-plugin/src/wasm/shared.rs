//! Helpers shared by the core-module (`plugin.rs`) and component-model
//! (`component.rs`) guest hosts.
//!
//! Both paths move the same JSON documents across the host/guest boundary
//! and apply the same middleware envelope, differing only in their
//! transport calls (`invoke_dispatch` vs `invoke_component_dispatch`).
//! These stateless helpers keep that shared logic (and its error wording)
//! in one place; session handling stays with each path because pooled
//! core-module stores and per-call component stores have fundamentally
//! different lifetimes.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::contributions::registrar::ContributionRegistrar;
use crate::contributions::NextFn;
use crate::error::{PluginError, PluginResult};

/// Serialize one guest-call input document to JSON.
pub fn encode_call_input<T: Serialize>(value: &T, what: &str) -> PluginResult<String> {
    serde_json::to_string(value)
        .map_err(|e| PluginError::WasmError(format!("serialize {what} failed: {e}")))
}

/// Deserialize one guest-call output document from JSON.
pub fn decode_call_output<T: DeserializeOwned>(bytes: &[u8], what: &str) -> PluginResult<T> {
    serde_json::from_slice(bytes)
        .map_err(|e| PluginError::WasmError(format!("deserialize {what} failed: {e}")))
}

/// Register declarative `tools` / `tool_descriptions` from a wasm guest
/// declaration. Entries are `Tool` / `ToolDescriptionData` JSON documents;
/// malformed entries fail registration loudly instead of running with
/// missing tools.
pub fn register_decl_tools(
    manifest: &crate::manifest::PluginManifest,
    tools: &[Value],
    tool_descriptions: &[Value],
    registrar: &mut dyn ContributionRegistrar,
) -> PluginResult<()> {
    for raw in tools {
        let tool: wf_types::tool::Tool =
            serde_json::from_value(raw.clone()).map_err(|e| PluginError::InvalidContribution {
                plugin_id: manifest.id.clone(),
                message: format!("invalid tool JSON: {e}"),
            })?;
        crate::manifest::validate_declared_tool(&manifest.id, &manifest.permissions, &tool)?;
        let id = tool.id.clone();
        registrar.register_tool(&id, tool)?;
    }
    for raw in tool_descriptions {
        let description: wf_types::tool_description::ToolDescriptionData =
            serde_json::from_value(raw.clone()).map_err(|e| PluginError::InvalidContribution {
                plugin_id: manifest.id.clone(),
                message: format!("invalid tool-description JSON: {e}"),
            })?;
        let id = description.id.clone();
        registrar.register_tool_description(&id, description)?;
    }
    Ok(())
}

/// Resolve a middleware guest answer into the chain decision.
///
/// Middleware answers with a boolean (legacy) or a `{proceed, context}`
/// envelope; the rewritten context threads downstream. Returns the final
/// context: either the short-circuit value or whatever the rest of the
/// chain produces.
pub async fn resolve_middleware_output(
    output: &[u8],
    incoming: &Value,
    next: NextFn,
) -> PluginResult<Value> {
    let response: Value = serde_json::from_slice(output).unwrap_or(Value::Null);
    let outcome = wf_plugin_sdk::contributions::parse_middleware_outcome(&response, incoming);
    if outcome.proceed {
        next(outcome.context).await
    } else {
        Ok(outcome.context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn call_input_output_roundtrip() {
        let input = json!({"q": 1});
        let encoded = encode_call_input(&input, "probe").expect("encodes");
        let decoded: Value = decode_call_output(encoded.as_bytes(), "probe").expect("decodes");
        assert_eq!(decoded, input);
    }

    #[test]
    fn call_codec_failures_carry_what() {
        // JSON objects require string keys, so a tuple-keyed map cannot
        // serialize.
        let bad = std::collections::HashMap::from([((1u32, 2u32), 3u32)]);
        let err = encode_call_input(&bad, "probe").expect_err("tuple keys");
        assert!(err.to_string().contains("serialize probe failed"));

        let err = decode_call_output::<Value>(b"not json", "probe").expect_err("bad json");
        assert!(err.to_string().contains("deserialize probe failed"));
    }

    #[tokio::test]
    async fn middleware_legacy_bool_threads_through_next() {
        let next: NextFn = Box::new(|ctx| Box::pin(async move { Ok(ctx) }));
        let out = resolve_middleware_output(b"true", &json!({"a": 1}), next)
            .await
            .expect("runs");
        assert_eq!(out, json!({"a": 1}));

        let next: NextFn = Box::new(|_| {
            Box::pin(async move { panic!("short-circuited chain must not call next") })
        });
        let out = resolve_middleware_output(b"false", &json!({"a": 1}), next)
            .await
            .expect("runs");
        assert_eq!(out, json!({"a": 1}));
    }

    #[tokio::test]
    async fn middleware_envelope_rewrites_and_short_circuits() {
        let next: NextFn = Box::new(|ctx| Box::pin(async move { Ok(ctx) }));
        let out = resolve_middleware_output(
            br#"{"proceed":true,"context":{"patched":1}}"#,
            &json!({"a": 1}),
            next,
        )
        .await
        .expect("runs");
        assert_eq!(out, json!({"patched": 1}));

        let next: NextFn = Box::new(|_| {
            Box::pin(async move { panic!("short-circuited chain must not call next") })
        });
        let out = resolve_middleware_output(
            br#"{"proceed":false,"context":{"stopped":true}}"#,
            &json!({"a": 1}),
            next,
        )
        .await
        .expect("runs");
        assert_eq!(out, json!({"stopped": true}));
    }

    #[tokio::test]
    async fn middleware_malformed_output_falls_back_to_legacy_proceed() {
        let next: NextFn = Box::new(|ctx| Box::pin(async move { Ok(ctx) }));
        let incoming = json!({"a": 1});
        let out = resolve_middleware_output(b"[1,2,3]", &incoming, next)
            .await
            .expect("runs");
        assert_eq!(out, incoming);
    }

    #[test]
    fn guest_rest_tool_shares_manifest_network_gate() {
        let tool = json!({
            "id": "fetch",
            "name": "fetch",
            "description": "calls a demo API",
            "tool_type": "rest",
            "config": { "base_url": "https://api.example.com" }
        });
        let denied: crate::manifest::PluginManifest = serde_json::from_value(json!({
            "id": "guest-rest",
            "version": "0.1.0",
            "entry_point": "plugin.wasm",
            "permissions": []
        }))
        .expect("manifest");

        let manager = crate::contributions::ContributionManager::new();
        manager.start_registration_with_permissions("guest-rest", denied.permissions.clone());
        let err = register_decl_tools(
            &denied,
            std::slice::from_ref(&tool),
            &[],
            &mut manager.as_registrar(),
        )
        .unwrap_err();
        assert!(matches!(err, PluginError::InvalidContribution { .. }));
        assert!(err.to_string().contains("network"), "unexpected: {err}");

        let allowed: crate::manifest::PluginManifest = serde_json::from_value(json!({
            "id": "guest-rest",
            "version": "0.1.0",
            "entry_point": "plugin.wasm",
            "permissions": ["tool", "network"]
        }))
        .expect("manifest");
        let manager = crate::contributions::ContributionManager::new();
        manager.start_registration_with_permissions("guest-rest", allowed.permissions.clone());
        register_decl_tools(
            &allowed,
            std::slice::from_ref(&tool),
            &[],
            &mut manager.as_registrar(),
        )
        .expect("declared tool with permissions registers");
    }
}

/// Run an async guest dispatch from a synchronous plugin trait method.
/// Multi-thread runtimes offload through `block_in_place`; a current-thread
/// runtime gets a scoped thread with its own current-thread runtime so the
/// sync wrapper never panics or deadlocks the caller's reactor.
pub fn run_blocking_on_runtime<F, Fut, T>(factory: F) -> PluginResult<T>
where
    F: FnOnce() -> Fut + Send,
    Fut: std::future::Future<Output = PluginResult<T>> + Send,
    T: Send,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(factory()))
        }
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| {
                            PluginError::WasmError(format!("build runtime for dispatch: {e}"))
                        })?;
                    runtime.block_on(factory())
                })
                .join()
                .map_err(|_| PluginError::WasmError("dispatch thread panicked".to_string()))?
        }),
        Err(_) => Err(PluginError::WasmError(
            "sync dispatch requires a tokio runtime".to_string(),
        )),
    }
}
