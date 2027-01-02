use std::sync::Arc;
use std::sync::Mutex;

use serde_json::Value;

use crate::error::{PluginError, PluginResult};

pub fn arm_hook(lua: &mlua::Lua, limits: super::pool::LuaExecutionLimits) -> PluginResult<()> {
    let deadline = limits.timeout.map(|t| std::time::Instant::now() + t);
    let max_kb = limits.memory_limit_kb;
    super::pool::set_protection_hook(lua, deadline, max_kb)
        .map_err(|e| PluginError::LuaError(e.to_string()))
}

pub async fn run_lua_blocking<F, T>(f: F) -> PluginResult<T>
where
    F: FnOnce() -> PluginResult<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| PluginError::LuaError(format!("lua task panicked: {e}")))?
}

/// Run a synchronous Lua trait method from possibly-async context. Only a
/// multi-thread runtime can use `block_in_place`; on a current-thread
/// runtime (or with no runtime) the closure runs inline, where the Lua
/// instruction hook still enforces time and memory limits.
pub fn run_lua_sync<F, T>(f: F) -> PluginResult<T>
where
    F: FnOnce() -> PluginResult<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(run_lua_blocking(f)))
        }
        _ => f(),
    }
}

pub fn with_guarded_lua<T>(
    lua: &Arc<Mutex<mlua::Lua>>,
    limits: super::pool::LuaExecutionLimits,
    f: impl FnOnce(&mlua::Lua) -> PluginResult<T>,
) -> PluginResult<T> {
    let start = std::time::Instant::now();
    let locked = lua
        .lock()
        .map_err(|e| PluginError::LuaError(e.to_string()))?;
    arm_hook(&locked, limits)?;
    let outcome = f(&locked);
    locked.remove_hook();
    let elapsed_ms = start.elapsed().as_millis();
    match &outcome {
        Ok(_) => {
            if elapsed_ms > 1_000 {
                tracing::debug!("lua call completed slowly: {}ms", elapsed_ms);
            }
        }
        Err(e) => {
            tracing::warn!("lua call failed after {}ms: {}", elapsed_ms, e);
        }
    }
    outcome
}

pub fn build_lua_context(
    lua: &mlua::Lua,
    ctx: &crate::context::PluginContext,
) -> PluginResult<mlua::Table> {
    let t = lua
        .create_table()
        .map_err(|e| PluginError::LuaError(format!("create context table: {}", e)))?;
    t.set("plugin_id", ctx.plugin_id.as_str())
        .map_err(|e| PluginError::LuaError(format!("set plugin_id: {}", e)))?;
    t.set("config", to_lua_value(lua, &ctx.config))
        .map_err(|e| PluginError::LuaError(format!("set config: {}", e)))?;
    Ok(t)
}

pub fn to_lua_value(lua: &mlua::Lua, value: &Value) -> mlua::Value {
    fn try_to_table(l: &mlua::Lua, v: &Value) -> Result<mlua::Value, mlua::Error> {
        match v {
            Value::Null => Ok(mlua::Value::Nil),
            Value::Bool(b) => Ok(mlua::Value::Boolean(*b)),
            Value::Number(n) => Ok(n
                .as_i64()
                .map(mlua::Value::Integer)
                .unwrap_or_else(|| mlua::Value::Number(n.as_f64().unwrap_or(0.0)))),
            Value::String(s) => Ok(mlua::Value::String(l.create_string(s.as_bytes())?)),
            Value::Array(arr) => {
                let t = l.create_table()?;
                for (i, v) in arr.iter().enumerate() {
                    t.set(i + 1, try_to_table(l, v)?)?;
                }
                Ok(mlua::Value::Table(t))
            }
            Value::Object(map) => {
                let t = l.create_table()?;
                for (k, v) in map {
                    t.set(k.as_str(), try_to_table(l, v)?)?;
                }
                Ok(mlua::Value::Table(t))
            }
        }
    }
    try_to_table(lua, value).unwrap_or(mlua::Value::Nil)
}

pub fn from_lua_value(value: mlua::Value) -> Value {
    fn try_convert(v: mlua::Value) -> Option<Value> {
        match v {
            mlua::Value::Nil => Some(Value::Null),
            mlua::Value::Boolean(b) => Some(Value::Bool(b)),
            mlua::Value::Integer(i) => Some(Value::Number(i.into())),
            mlua::Value::Number(n) => {
                if n.is_nan() || n.is_infinite() {
                    Some(Value::Null)
                } else {
                    Some(Value::Number(
                        serde_json::Number::from_f64(n).unwrap_or(0.into()),
                    ))
                }
            }
            mlua::Value::String(s) => match s.to_str() {
                Ok(s) => Some(Value::String(s.to_owned())),
                Err(_) => Some(Value::Null),
            },
            mlua::Value::Table(t) => {
                let mut is_array = true;
                let mut map = serde_json::Map::new();
                let mut arr: Vec<Value> = Vec::new();
                for pair in t.pairs::<mlua::Value, mlua::Value>() {
                    let (k, v) = match pair {
                        Ok(p) => p,
                        Err(_) => continue,
                    };
                    let v = try_convert(v).unwrap_or(Value::Null);
                    match k {
                        mlua::Value::Integer(i) if i >= 1 => {
                            let idx = (i - 1) as usize;
                            while arr.len() <= idx {
                                arr.push(Value::Null);
                            }
                            arr[idx] = v;
                        }
                        mlua::Value::String(s) => {
                            is_array = false;
                            if let Ok(s) = s.to_str() {
                                map.insert(s.to_owned(), v);
                            }
                        }
                        _ => is_array = false,
                    }
                }
                if is_array && !arr.is_empty() {
                    Some(Value::Array(arr))
                } else {
                    Some(Value::Object(map))
                }
            }
            _ => Some(Value::Null),
        }
    }
    try_convert(value).unwrap_or(Value::Null)
}

/// Resolve a shared registry key to a function against the current Lua
/// state. Handles are rebound after a state rebuild, so callers always go
/// through this lookup instead of caching the function itself.
pub fn registry_function(
    lua: &mlua::Lua,
    key: &Arc<Mutex<mlua::RegistryKey>>,
) -> PluginResult<mlua::Function> {
    let guard = wf_common::lock::lock_ok(key.lock());
    lua.registry_value::<mlua::Function>(&guard)
        .map_err(|e| PluginError::LuaError(e.to_string()))
}

/// Resolve a shared registry key to a table (codec/auth implementations)
/// against the current Lua state.
pub fn registry_table(
    lua: &mlua::Lua,
    key: &Arc<Mutex<mlua::RegistryKey>>,
) -> PluginResult<mlua::Table> {
    let guard = wf_common::lock::lock_ok(key.lock());
    lua.registry_value::<mlua::Table>(&guard)
        .map_err(|e| PluginError::LuaError(e.to_string()))
}

pub fn create_lua_handler_table(lua: &mlua::Lua) -> PluginResult<mlua::Table> {
    lua.create_table()
        .map_err(|e| PluginError::LuaError(format!("create table: {}", e)))
}

pub fn set_table_str(t: &mlua::Table, k: &str, v: &str) -> PluginResult<()> {
    t.set(k, v)
        .map_err(|e| PluginError::LuaError(format!("set {k}: {e}")))
}

pub fn set_table_value(t: &mlua::Table, k: &str, v: mlua::Value) -> PluginResult<()> {
    t.set(k, v)
        .map_err(|e| PluginError::LuaError(format!("set {k}: {e}")))
}
