//! Predefined browser-use tools: ego-lite driven through its CLI.
//!
//! `ego-browser` exposes no MCP surface, so this module is an execution
//! engine rather than a tool catalogue: two native tools share one driver
//! that spawns a short-lived `ego-browser nodejs` process per call. All
//! durable state (task spaces, pages) lives in the browser service; the
//! adapter only binds each execution to its space.

pub mod driver;
pub mod script;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use wf_integration::BrowserConfig;
use wf_types::tool::{Tool, ToolExposure, ToolMetadata, ToolParameterSchema, ToolRiskLevel};

use crate::executor::StatelessAsyncHandler;
use crate::registry::ToolRegistry;

pub use driver::{BrowserDriver, BROWSER_FINISH_TOOL, BROWSER_RUN_TOOL};

/// Metadata key marking a tool as always requiring a human.
const MANUAL_GATE_KEY: &str = "requires_manual_gate";

/// Condensed operator guide for the script tool. The full versioned Skill
/// guide (`ego-browser skill`, several hundred lines) stays out of the
/// per-turn schema; the model pulls API details with `help()` inside a
/// script when it needs them.
const RUN_DESCRIPTION: &str = "Run a JavaScript snippet in the ego browser (ego-lite) bound to this execution's task space. \
The snippet runs in Node with `task` already bound to your space: use `task.page(\"p1\")`, `await page.goto(url)`, \
`await page.snapshot()`, `await page.screenshot({path:\"C:/.../shot.png\"})`, clicks/fills/keyboard, `page.evaluate()`, \
`help()` for API signatures. Print the final state (snapshot or JSON) last; it becomes the next round's input. \
All time values are milliseconds. Screenshots must use absolute Windows paths with forward slashes; \
paths printed in output are attached back automatically. One goal keeps one space: do not create new spaces to \
recover from stuck pages. Never declare `__WF_`-prefixed bindings.";

/// Build the native tool definition for the script runner.
fn run_tool(config: &BrowserConfig) -> Tool {
    let mut properties = BTreeMap::new();
    properties.insert(
        "script".to_string(),
        wf_types::tool::ToolPropertySchema {
            r#ref: None,
            property_type: "string".to_string(),
            description: Some(
                "JavaScript snippet to run. Top-level await is supported; `task` is pre-bound to \
                 this execution's task space. Keep one goal's work in this space."
                    .to_string(),
            ),
            r#enum: None,
            items: None,
            properties: None,
            required: None,
            additional_properties: None,
            default: None,
            pattern: None,
            min_length: None,
            max_length: None,
            minimum: None,
            maximum: None,
            exclusive_minimum: None,
            exclusive_maximum: None,
            min_items: None,
            max_items: None,
            min_properties: None,
            format: None,
        },
    );
    properties.insert(
        "timeout_ms".to_string(),
        wf_types::tool::ToolPropertySchema {
            r#ref: None,
            property_type: "number".to_string(),
            description: Some(
                "Per-call bound in milliseconds. Absent uses the backend default.".to_string(),
            ),
            r#enum: None,
            items: None,
            properties: None,
            required: None,
            additional_properties: None,
            default: None,
            pattern: None,
            min_length: None,
            max_length: None,
            minimum: None,
            maximum: None,
            exclusive_minimum: None,
            exclusive_maximum: None,
            min_items: None,
            max_items: None,
            min_properties: None,
            format: None,
        },
    );
    let mut custom_fields = wf_types::Metadata::new();
    custom_fields.insert(MANUAL_GATE_KEY.to_string(), Value::Bool(true));
    if config.grant_scope == wf_integration::BrowserGrantScope::PerExecution {
        custom_fields.insert(
            driver::BROWSER_GRANT_SCOPE_KEY.to_string(),
            Value::String(config.grant_scope.as_str().to_string()),
        );
    }
    Tool {
        id: BROWSER_RUN_TOOL.to_string(),
        name: BROWSER_RUN_TOOL.to_string(),
        description: RUN_DESCRIPTION.to_string(),
        tool_type: wf_types::tool::ToolType::Stateless,
        parameters: Some(ToolParameterSchema {
            r#type: "object".into(),
            properties,
            required: vec!["script".to_string()],
            additional_properties: Some(false),
        }),
        metadata: Some(ToolMetadata {
            category: Some("browser".to_string()),
            tags: Some(vec![
                "browser".to_string(),
                "ego".to_string(),
                "automation".to_string(),
            ]),
            documentation_url: None,
            custom_fields: Some(custom_fields),
            risk_level: Some(ToolRiskLevel::Execute),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: Some(ToolExposure::Direct),
        }),
        config: Some(json!({ "browser_tool": "run" })),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

/// Build the native tool definition for early space release.
fn finish_tool() -> Tool {
    Tool {
        id: BROWSER_FINISH_TOOL.to_string(),
        name: BROWSER_FINISH_TOOL.to_string(),
        description: "Release this execution's browser task space now, closing its pages. \
            The runtime also releases the space when the execution ends; call this only to free \
            the browser early."
            .to_string(),
        tool_type: wf_types::tool::ToolType::Stateless,
        parameters: Some(ToolParameterSchema {
            r#type: "object".into(),
            properties: BTreeMap::new(),
            required: Vec::new(),
            additional_properties: Some(false),
        }),
        metadata: Some(ToolMetadata {
            category: Some("browser".to_string()),
            tags: Some(vec!["browser".to_string(), "ego".to_string()]),
            documentation_url: None,
            custom_fields: None,
            risk_level: Some(ToolRiskLevel::Interaction),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: Some(ToolExposure::Direct),
        }),
        config: Some(json!({ "browser_tool": "finish" })),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

fn run_handler(driver: &BrowserDriver) -> StatelessAsyncHandler {
    let driver = driver.clone();
    Arc::new(move |parameters: Value, ctx| {
        let driver = driver.clone();
        Box::pin(async move {
            let script = parameters
                .get("script")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let timeout_ms = parameters
                .get("timeout_ms")
                .and_then(Value::as_f64)
                .map(|secs| secs as u64);
            driver
                .run_script(
                    &ctx.execution_id,
                    script,
                    timeout_ms,
                    ctx.cancellation.clone(),
                )
                .await
                .map_err(|error| match error {
                    crate::error::ToolError::Timeout { timeout_ms, .. } => {
                        crate::error::ToolError::Timeout {
                            tool_id: BROWSER_RUN_TOOL.to_string(),
                            timeout_ms,
                        }
                    }
                    crate::error::ToolError::Cancelled { .. } => {
                        crate::error::ToolError::Cancelled {
                            tool_id: BROWSER_RUN_TOOL.to_string(),
                        }
                    }
                    other => other,
                })
        })
    })
}

fn finish_handler(driver: &BrowserDriver) -> StatelessAsyncHandler {
    let driver = driver.clone();
    Arc::new(move |_: Value, ctx| {
        let driver = driver.clone();
        Box::pin(async move {
            driver.release_execution(&ctx.execution_id).await;
            Ok(json!({
                "content": [{ "type": "text", "text": "browser task space released" }],
                "success": true,
            }))
        })
    })
}

/// Register the browser tools and their handlers. Returns the number of
/// registered tools so startup logs can report the real surface.
pub fn register_browser_tools(registry: &ToolRegistry, driver: &BrowserDriver) -> usize {
    let run = run_tool(driver.config());
    let finish = finish_tool();
    let run_id = run.id.clone();
    let finish_id = finish.id.clone();
    registry.register_tool(run);
    registry.register_stateless_async_handler(&run_id, run_handler(driver));
    registry.register_tool(finish);
    registry.register_stateless_async_handler(&finish_id, finish_handler(driver));
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BrowserConfig {
        BrowserConfig {
            enabled: true,
            ..BrowserConfig::default()
        }
    }

    #[test]
    fn run_tool_is_gated_execute_and_names_its_param() {
        let tool = run_tool(&config());
        assert_eq!(tool.id, "browser_run");
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.risk_level),
            Some(ToolRiskLevel::Execute)
        );
        let custom = tool
            .metadata
            .as_ref()
            .and_then(|m| m.custom_fields.as_ref())
            .expect("custom fields");
        assert_eq!(
            custom.get(MANUAL_GATE_KEY).and_then(Value::as_bool),
            Some(true)
        );
        let parameters = tool.parameters.expect("parameters");
        assert!(parameters.properties.contains_key("script"));
        assert_eq!(parameters.required, vec!["script".to_string()]);
    }

    #[test]
    fn a_wider_grant_scope_is_exposed_as_approval_metadata() {
        let per_call = run_tool(&config());
        let custom = per_call
            .metadata
            .as_ref()
            .and_then(|m| m.custom_fields.as_ref())
            .expect("custom fields");
        assert!(!custom.contains_key(driver::BROWSER_GRANT_SCOPE_KEY));
        let wide = BrowserConfig {
            grant_scope: wf_integration::BrowserGrantScope::PerExecution,
            ..config()
        };
        let tool = run_tool(&wide);
        let custom = tool
            .metadata
            .as_ref()
            .and_then(|m| m.custom_fields.as_ref())
            .expect("custom fields");
        assert_eq!(
            custom
                .get(driver::BROWSER_GRANT_SCOPE_KEY)
                .and_then(Value::as_str),
            Some("per_execution")
        );
    }

    #[test]
    fn finish_tool_is_ungated_interaction() {
        let tool = finish_tool();
        assert_eq!(tool.id, "browser_finish");
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.risk_level),
            Some(ToolRiskLevel::Interaction)
        );
        assert!(
            tool.metadata
                .as_ref()
                .and_then(|m| m.custom_fields.as_ref())
                .is_none()
        );
    }

    #[test]
    fn registration_returns_the_tool_count() {
        let registry = ToolRegistry::new();
        let target = wf_integration::BrowserTarget {
            exe: "ego-browser".to_string(),
            server_name: None,
        };
        let driver = BrowserDriver::new(target, config());
        assert_eq!(register_browser_tools(&registry, &driver), 2);
        assert!(registry.get_tool(BROWSER_RUN_TOOL).is_some());
        assert!(registry.get_tool(BROWSER_FINISH_TOOL).is_some());
    }
}
