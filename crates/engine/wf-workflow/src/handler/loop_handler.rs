use std::collections::HashMap;

use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_types::node::StaticNodeType;

use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;
use crate::loop_state::{
    current_item, enter_loop, exit_loop, find_loop, loop_condition_met, update_loop, LoopState,
    LOOP_MAX_ITERATIONS_CAP_KEY, MAX_ITERATIONS_CAP,
};
use crate::variable::VariableResolver;

pub struct LoopStartHandler;

#[async_trait]
impl NodeHandler for LoopStartHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::LoopStart
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl LoopStartHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);

        let loop_id = config
            .get("loop_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&ctx.node_id)
            .to_string();

        let max_iterations = match config.get("max_iterations") {
            None | Some(Value::Null) => 100u32,
            Some(v) => v.as_u64().ok_or_else(|| {
                WorkflowError::LoopError(format!(
                    "max_iterations must be an integer for loop '{}', got: {}",
                    loop_id, v
                ))
            })? as u32,
        };
        // Runtime-injected cap (from limits configuration) wins over the
        // built-in constant when present.
        let max_iterations_cap = ctx
            .variables
            .get(LOOP_MAX_ITERATIONS_CAP_KEY)
            .and_then(|v| v.as_u64())
            .unwrap_or(MAX_ITERATIONS_CAP as u64) as u32;
        if max_iterations > max_iterations_cap {
            return Err(WorkflowError::LoopError(format!(
                "max_iterations ({}) exceeds the allowed limit ({}) for loop '{}'",
                max_iterations, max_iterations_cap, loop_id
            )));
        }

        let break_condition = config
            .get("break_condition")
            .and_then(|c| c.as_str())
            .filter(|s| !s.trim().is_empty());

        // First visit: resolve the iterable, import variable_inputs and push
        // the loop state.
        if find_loop(&ctx.variables, &loop_id)?.is_none() {
            let iterable = resolve_iterable(config, ctx)?;
            let variable_name = config
                .get("data_source")
                .and_then(|d| d.get("variable_name"))
                .and_then(|v| v.as_str())
                .map(String::from);

            let mut imported_variables = Vec::new();
            let mut imported_snapshots = HashMap::new();
            if let Some(inputs) = config.get("variable_inputs").and_then(|v| v.as_array()) {
                for input in inputs {
                    if let Some(name) = input.get("internal_name").and_then(|v| v.as_str()) {
                        if !imported_variables.iter().any(|n| n == name) {
                            imported_variables.push(name.to_string());
                        }
                    }
                }
            }
            // The loop variable is scoped to the loop like an import: a
            // shadowing entry restores on exit, an absent entry is removed.
            if let Some(ref name) = variable_name {
                if !imported_variables.iter().any(|n| n == name) {
                    imported_variables.push(name.clone());
                }
            }
            // Snapshot pre-existing values before the self-mapping below
            // overwrites them, so loop exit restores instead of deletes.
            for name in &imported_variables {
                if let Some(previous) = ctx.variables.get(name) {
                    imported_snapshots.insert(name.clone(), previous.clone());
                }
            }
            if config
                .get("variable_inputs")
                .and_then(|v| v.as_array())
                .is_some()
            {
                crate::handler::variable_mapping::apply_variable_inputs(
                    config,
                    &ctx.variables,
                    &ctx.variables,
                )?;
            }

            enter_loop(
                &ctx.variables,
                LoopState {
                    loop_id: loop_id.clone(),
                    iterable,
                    current_index: 0,
                    max_iterations,
                    iteration_count: 0,
                    variable_name,
                    imported_variables,
                    imported_snapshots,
                    iteration_started: false,
                    iteration_nodes: Vec::new(),
                },
            )?;
        }

        let mut state = find_loop(&ctx.variables, &loop_id)?
            .ok_or_else(|| WorkflowError::LoopError("loop state missing".to_string()))?;

        // The current iteration has already been started (retry / checkpoint
        // resume re-entry): pass through without advancing.
        if state.iteration_started {
            return Ok(NodeExecutionResult::simple(ctx.input.clone()));
        }

        // Symmetric break condition on LOOP_START. When the break fires the
        // loop terminates and the flow routes to the loop's LOOP_END (the
        // exit point), which forwards through its outgoing edges.
        if let Some(cond) = break_condition {
            if evaluate_condition(ctx, cond)? {
                exit_loop(&ctx.variables, &loop_id)?;
                let next = find_loop_end_node(ctx, &loop_id).map(|id| vec![id]);
                return Ok(NodeExecutionResult {
                    output: ctx.input.clone(),
                    next_node_ids: next.unwrap_or_default(),
                    metadata: HashMap::new(),
                });
            }
        }

        if !loop_condition_met(&state) {
            exit_loop(&ctx.variables, &loop_id)?;
            let next = find_loop_end_node(ctx, &loop_id).map(|id| vec![id]);
            return Ok(NodeExecutionResult {
                output: ctx.input.clone(),
                next_node_ids: next.unwrap_or_default(),
                metadata: HashMap::new(),
            });
        }

        let item = current_item(&state).ok_or_else(|| {
            WorkflowError::LoopError(format!(
                "Iterable exhausted at index {} for loop '{}'",
                state.current_index, loop_id
            ))
        })?;
        if let Some(ref var_name) = state.variable_name {
            ctx.set_variable(var_name.clone(), item)?;
        }

        state.iteration_count += 1;
        state.current_index += 1;
        state.iteration_started = true;
        // A new iteration begins: reset the per-iteration completion
        // tracking.
        state.iteration_nodes = Vec::new();
        update_loop(&ctx.variables, state)?;

        Ok(NodeExecutionResult::simple(ctx.input.clone()))
    }
}

pub struct LoopEndHandler;

#[async_trait]
impl NodeHandler for LoopEndHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::LoopEnd
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl LoopEndHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
        let loop_id = config
            .get("loop_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .ok_or_else(|| {
                WorkflowError::LoopError(format!(
                    "LOOP_END node ({}) must have a non-empty loop_id in its config",
                    ctx.node_id
                ))
            })?;

        let break_condition = config
            .get("break_condition")
            .and_then(|c| c.as_str())
            .filter(|s| !s.trim().is_empty());
        let loop_start_node_id = config.get("loop_start_node_id").and_then(|t| t.as_str());

        let Some(mut state) = find_loop(&ctx.variables, &loop_id)? else {
            // No active loop state: nothing to evaluate, flow forward. The
            // forward is kept for tolerance, but the miss is logged so a
            // miswired LOOP_END (wrong loop_id, loop already terminated)
            // can be found instead of looping silently.
            tracing::warn!(
                node_id = ctx.node_id,
                loop_id,
                "LOOP_END reached with no active loop state; flowing forward without evaluating conditions"
            );
            return Ok(NodeExecutionResult::simple(ctx.input.clone()));
        };

        let mut terminate = false;
        if let Some(cond) = break_condition {
            if evaluate_condition(ctx, cond)? {
                terminate = true;
            }
        }
        if !terminate && !loop_condition_met(&state) {
            terminate = true;
        }

        let mut metadata = HashMap::new();
        {
            use wf_execution_shared::context::node_metadata as keys;
            metadata.insert(keys::LOOP_ID.to_string(), Value::String(loop_id.clone()));
            metadata.insert(
                keys::ITERATION.to_string(),
                Value::Number(state.iteration_count.into()),
            );
        }

        if terminate {
            exit_loop(&ctx.variables, &loop_id)?;
            metadata.insert(
                wf_execution_shared::context::node_metadata::SHOULD_CONTINUE.to_string(),
                Value::Bool(false),
            );
            return Ok(NodeExecutionResult {
                output: ctx.input.clone(),
                next_node_ids: Vec::new(),
                metadata,
            });
        }

        // Continue with the next iteration: acknowledge the consumed
        // iteration so the next LOOP_START visit advances the state.
        state.iteration_started = false;
        update_loop(&ctx.variables, state)?;

        let next_node_ids = if let Some(target) = loop_start_node_id {
            vec![target.to_string()]
        } else {
            Vec::new()
        };
        metadata.insert(
            wf_execution_shared::context::node_metadata::SHOULD_CONTINUE.to_string(),
            Value::Bool(true),
        );

        Ok(NodeExecutionResult {
            output: ctx.input.clone(),
            next_node_ids,
            metadata,
        })
    }
}

/// Resolve the `data_source.iterable` config: `{{scope.path}}` /
/// `${path}` variable expressions or a direct iterable value (array,
/// object, number, string).
fn resolve_iterable(config: &Value, ctx: &NodeExecutionContext) -> WorkflowResult<Value> {
    let Some(raw) = config.get("data_source").and_then(|d| d.get("iterable")) else {
        // Counting loop: no data source.
        return Ok(Value::Null);
    };

    let resolved = match raw {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with("{{") && trimmed.ends_with("}}") {
                let path = &trimmed[2..trimmed.len() - 2];
                resolve_expression(path, ctx)?
            } else if trimmed.starts_with("${") && trimmed.ends_with("}") {
                let system = ctx.system_context();
                VariableResolver::resolve_str(trimmed, &ctx.variables, Some(&system))
            } else if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                parsed
            } else {
                Value::String(s.clone())
            }
        }
        other => other.clone(),
    };

    if resolved.is_null() {
        return Err(WorkflowError::LoopError(format!(
            "Iterable resolved to null: {}",
            raw
        )));
    }
    if !matches!(
        resolved,
        Value::Array(_) | Value::Object(_) | Value::Number(_) | Value::String(_)
    ) {
        return Err(WorkflowError::LoopError(format!(
            "Iterable must be an array, object, number, string, or variable expression like {{input.list}}. Got: {}",
            resolved
        )));
    }
    Ok(resolved)
}

/// Resolve a `scope.path` expression: `input.*` reads the node input,
/// `execution.*` reads the execution variables, `output.*` is not
/// available in the loop context.
fn resolve_expression(path: &str, ctx: &NodeExecutionContext) -> WorkflowResult<Value> {
    let trimmed = path.trim();
    let Some((scope, rest)) = trimmed.split_once('.') else {
        return Err(WorkflowError::LoopError(format!(
            "Invalid variable scope in iterable expression '{}'. Supported scopes: input, output, execution",
            trimmed
        )));
    };

    let expression = match scope {
        "input" => format!("${{input.{}}}", rest),
        "execution" => format!("${{{}}}", rest),
        "output" => {
            return Err(WorkflowError::LoopError(
                "Iterable expression uses the 'output' scope, which is not available in the loop context"
                    .to_string(),
            ))
        }
        other => {
            return Err(WorkflowError::LoopError(format!(
                "Invalid variable scope '{}'. Supported scopes: input, output, execution",
                other
            )))
        }
    };

    let resolved = {
        let system = ctx.system_context();
        VariableResolver::resolve(
            &Value::String(expression.clone()),
            &ctx.variables,
            Some(&system),
        )
    };
    if matches!(&resolved, Value::String(s) if *s == expression) {
        return Err(WorkflowError::LoopError(format!(
            "Variable '{}' not found in the loop context",
            trimmed
        )));
    }
    Ok(resolved)
}

/// Evaluate a break condition string against the execution variables. An
/// evaluation failure is a broken condition (config/misuse), not a "does not
/// break" answer: it surfaces as a loop error instead of silently spinning
/// the loop to its iteration cap.
fn evaluate_condition(ctx: &NodeExecutionContext, condition: &str) -> WorkflowResult<bool> {
    let mut vars = HashMap::new();
    for entry in ctx.variables.iter() {
        vars.insert(entry.key().clone(), entry.value().clone());
    }
    wf_core::condition::ConditionEvaluator::evaluate(condition, &vars).map_err(|e| {
        WorkflowError::LoopError(format!(
            "break_condition '{}' evaluation failed: {}",
            condition, e
        ))
    })
}

/// Locate the LOOP_END node of `loop_id` in the execution graph (used as the
/// exit routing target when LOOP_START terminates the loop).
fn find_loop_end_node(ctx: &NodeExecutionContext, loop_id: &str) -> Option<String> {
    let graph = ctx.graph_structure.as_ref()?;
    graph.nodes.iter().find_map(|n| {
        if n.node_type != "LOOP_END" {
            return None;
        }
        let id = n.inner.get("loop_id").and_then(|v| v.as_str())?;
        if id == loop_id {
            Some(n.id.clone())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashmap::DashMap;
    use std::sync::Arc;

    fn ctx_with(config: Value) -> NodeExecutionContext {
        let mut ctx = NodeExecutionContext::new(
            wf_common::generate_id(),
            "ls".to_string(),
            StaticNodeType::LoopStart,
            Value::Null,
            Arc::new(DashMap::new()),
        );
        ctx.node_config = Some(config);
        ctx
    }

    #[test]
    fn resolve_iterable_forms() {
        let ctx = ctx_with(serde_json::json!({}));
        // Counting loop
        assert_eq!(
            resolve_iterable(&serde_json::json!({}), &ctx).unwrap(),
            Value::Null
        );
        // Raw array (config carries the value directly)
        assert_eq!(
            resolve_iterable(
                &serde_json::json!({"data_source": {"iterable": ["a", "b"], "variable_name": "x"}}),
                &ctx
            )
            .unwrap(),
            serde_json::json!(["a", "b"])
        );
        // Raw number
        assert_eq!(
            resolve_iterable(
                &serde_json::json!({"data_source": {"iterable": 5, "variable_name": "x"}}),
                &ctx
            )
            .unwrap(),
            serde_json::json!(5)
        );
        // String literal
        assert_eq!(
            resolve_iterable(
                &serde_json::json!({"data_source": {"iterable": "abc", "variable_name": "x"}}),
                &ctx
            )
            .unwrap(),
            Value::String("abc".to_string())
        );
    }

    #[test]
    fn resolve_iterable_from_variables() {
        let ctx = ctx_with(serde_json::json!({}));
        ctx.variables
            .insert("items".to_string(), serde_json::json!([1, 2, 3]));
        let cfg = serde_json::json!({"data_source": {"iterable": "{{execution.items}}", "variable_name": "x"}});
        assert_eq!(
            resolve_iterable(&cfg, &ctx).unwrap(),
            serde_json::json!([1, 2, 3])
        );

        let cfg =
            serde_json::json!({"data_source": {"iterable": "${items}", "variable_name": "x"}});
        assert_eq!(
            resolve_iterable(&cfg, &ctx).unwrap(),
            serde_json::json!([1, 2, 3])
        );

        let cfg = serde_json::json!({"data_source": {"iterable": "{{execution.missing}}", "variable_name": "x"}});
        let err = resolve_iterable(&cfg, &ctx).unwrap_err();
        assert!(err.to_string().contains("not found"), "{}", err);

        let cfg = serde_json::json!({"data_source": {"iterable": "{{bogus.items}}", "variable_name": "x"}});
        let err = resolve_iterable(&cfg, &ctx).unwrap_err();
        assert!(
            err.to_string().contains("Invalid variable scope"),
            "{}",
            err
        );
    }

    #[tokio::test]
    async fn loop_end_missing_loop_id_fails() {
        let mut ctx = NodeExecutionContext::new(
            wf_common::generate_id(),
            "le".to_string(),
            StaticNodeType::LoopEnd,
            Value::Null,
            Arc::new(DashMap::new()),
        );
        ctx.node_config = Some(serde_json::json!({}));
        let err = LoopEndHandler
            .execute_inner(&mut ctx)
            .await
            .err()
            .expect("missing loop_id must fail");
        assert!(err.to_string().contains("non-empty loop_id"), "{err}");
    }

    #[tokio::test]
    async fn loop_start_rejects_non_integer_max_iterations() {
        let mut ctx = ctx_with(serde_json::json!({
            "loop_id": "l1",
            "max_iterations": "many",
        }));
        let err = LoopStartHandler
            .execute_inner(&mut ctx)
            .await
            .err()
            .expect("non-integer max_iterations must fail");
        assert!(
            err.to_string()
                .contains("max_iterations must be an integer"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn loop_variable_is_scoped_and_restored() {
        let mut ctx = ctx_with(serde_json::json!({
            "loop_id": "l1",
            "max_iterations": 1,
            "data_source": {"iterable": ["a"], "variable_name": "item"},
        }));
        ctx.variables
            .insert("item".to_string(), serde_json::json!("outer"));
        LoopStartHandler.execute_inner(&mut ctx).await.unwrap();
        assert_eq!(
            ctx.variables.get("item").unwrap().clone(),
            serde_json::json!("a")
        );
        let state = find_loop(&ctx.variables, "l1").unwrap().unwrap();
        assert!(state.imported_variables.contains(&"item".to_string()));
        exit_loop(&ctx.variables, "l1").unwrap();
        assert_eq!(
            ctx.variables.get("item").unwrap().clone(),
            serde_json::json!("outer")
        );
    }

    #[tokio::test]
    async fn loop_cap_injection_controls_max_iterations() {
        // A runtime-injected cap (from limits configuration) wins over the
        // built-in constant: a loop declaring more iterations is rejected.
        let mut ctx = ctx_with(serde_json::json!({
            "loop_id": "loop-1",
            "max_iterations": 5000,
        }));
        ctx.variables.insert(
            LOOP_MAX_ITERATIONS_CAP_KEY.to_string(),
            serde_json::json!(1000),
        );
        let handler = LoopStartHandler;
        let err = handler
            .execute_inner(&mut ctx)
            .await
            .err()
            .expect("expected LoopError from injected cap");
        assert!(
            err.to_string().contains("exceeds the allowed limit"),
            "unexpected error: {err}"
        );

        // Without injection the built-in cap (10000) applies.
        let mut ctx = ctx_with(serde_json::json!({
            "loop_id": "loop-2",
            "max_iterations": 10001,
        }));
        let err = handler
            .execute_inner(&mut ctx)
            .await
            .err()
            .expect("expected LoopError from built-in cap");
        assert!(
            err.to_string().contains("exceeds the allowed limit"),
            "unexpected error: {err}"
        );
    }
}
