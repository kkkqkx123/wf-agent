use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_execution_shared::error::ExecutionSharedResult;
use wf_types::node::StaticNodeType;

use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;
use crate::variable::evaluate_expression;

fn is_readonly_var(name: &str) -> bool {
    wf_execution_shared::context::is_internal_variable(name)
        || wf_execution_shared::context::is_system_reserved_variable(name)
}

pub struct VariableHandler;

#[async_trait]
impl NodeHandler for VariableHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Variable
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl VariableHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
        let variable_name = config
            .get("variable_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                WorkflowError::VariableError(
                    "VARIABLE node requires a 'variable_name' config".to_string(),
                )
            })?;

        let readonly = config
            .get("readonly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_readonly_var(variable_name) || readonly {
            return Err(WorkflowError::VariableError(format!(
                "Cannot modify read-only variable: {}",
                variable_name
            )));
        }

        // Variables declared `readonly` in the workflow definition are
        // skipped (no write, execution continues).
        if ctx
            .readonly_variables
            .as_ref()
            .is_some_and(|declared| declared.contains(variable_name))
        {
            let mut metadata = std::collections::HashMap::new();
            {
                use wf_execution_shared::context::node_metadata as keys;
                metadata.insert(
                    keys::VARIABLE_NAME.to_string(),
                    Value::String(variable_name.to_string()),
                );
                metadata.insert(
                    keys::SKIPPED.to_string(),
                    Value::String("declared_readonly".to_string()),
                );
            }
            return Ok(NodeExecutionResult {
                output: ctx.input.clone(),
                next_node_ids: Vec::new(),
                metadata,
            });
        }

        let old_value = ctx.get_variable(variable_name);

        let resolved = match config.get("expression").and_then(|v| v.as_str()) {
            Some(expression) => {
                let system = ctx.system_context();
                evaluate_expression(expression, &ctx.variables, Some(&system)).map_err(|e| {
                    WorkflowError::VariableError(format!("VARIABLE '{}': {}", variable_name, e))
                })?
            }
            // No expression: fall back to the node input payload.
            None => ctx.input.clone(),
        };

        let variable_type = config.get("variable_type").and_then(|v| v.as_str());
        let resolved =
            crate::variable::convert_variable_type(variable_name, resolved, variable_type)?;

        // Declared merge strategy: node config wins, the execution-wide
        // declaration map (built from variable declaration metadata) is
        // the default, absent means historical overwrite. Unknown names
        // fail the write instead of silently falling back.
        let declared_raw = ctx
            .merge_strategies
            .as_ref()
            .and_then(|strategies| strategies.get(variable_name))
            .map(String::as_str);
        let override_raw = config
            .get(crate::variable::MERGE_STRATEGY_CONFIG_KEY)
            .and_then(|v| v.as_str());
        let strategy =
            crate::variable::parse_merge_strategy(override_raw.or(declared_raw)).map_err(
                |reason| {
                    WorkflowError::VariableError(format!(
                        "VARIABLE '{}': {}",
                        variable_name, reason
                    ))
                },
            )?;
        let merged =
            crate::variable::apply_merge_strategy(old_value.as_ref(), resolved, strategy);

        ctx.set_variable(variable_name.to_string(), merged.clone())?;

        let mut metadata = std::collections::HashMap::new();
        {
            use wf_execution_shared::context::node_metadata as keys;
            metadata.insert(
                keys::VARIABLE_NAME.to_string(),
                Value::String(variable_name.to_string()),
            );
            if let Some(old) = old_value {
                metadata.insert(keys::OLD_VALUE.to_string(), old.clone());
            }
            metadata.insert(keys::NEW_VALUE.to_string(), merged);
        }

        Ok(NodeExecutionResult {
            output: ctx.input.clone(),
            next_node_ids: Vec::new(),
            metadata,
        })
    }
}
