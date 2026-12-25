//! End-to-end routing tests for the prebuilt dev workflow graph.
//!
//! The agent loops, the confirmation gate and the gates script are
//! replaced by queue-driven stubs so each test drives one routing path
//! through the real coordinator: approval, revision, gate failure,
//! rework, redesign, and revisit-budget exhaustion. The stubs write the
//! same workflow variables the real nodes write (plan_path, verdict,
//! gates_passed, design_approved), so edge conditions evaluate exactly
//! as they do in production.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_tools::registry::ToolRegistry;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowExecutionOptions;
use wf_workflow::handler::NodeHandler;
use wf_workflow::{HandlerRegistry, WorkflowExecutor, WorkflowResult, WorkflowRunRequest};

type Counts = Arc<Mutex<HashMap<String, u32>>>;
type Visits = Arc<Mutex<VecDeque<String>>>;

fn bump(counts: &Counts, node_id: &str) -> u32 {
    let mut counts = counts.lock().expect("counts lock");
    let entry = counts.entry(node_id.to_string()).or_insert(0);
    *entry += 1;
    *entry
}

fn count(counts: &Counts, node_id: &str) -> u32 {
    counts
        .lock()
        .expect("counts lock")
        .get(node_id)
        .copied()
        .unwrap_or(0)
}

/// Agent loop stand-in dispatching on node id the way the dev workflow
/// roles behave: design publishes the plan path, execute produces the
/// change, accept publishes the next queued verdict.
struct AgentStub {
    counts: Counts,
    verdicts: Visits,
}

#[async_trait]
impl NodeHandler for AgentStub {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::AgentLoop
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        let visit = bump(&self.counts, &ctx.node_id);
        match ctx.node_id.as_str() {
            "design" => {
                ctx.set_variable(
                    "plan_path".to_string(),
                    serde_json::json!("docs/plan/dev-workflow-test.md"),
                )?;
                Ok(NodeExecutionResult::simple(serde_json::json!(format!(
                    "plan v{visit}"
                ))))
            }
            "execute" => Ok(NodeExecutionResult::simple(serde_json::json!(format!(
                "impl v{visit}"
            )))),
            "accept" => {
                let verdict = self
                    .verdicts
                    .lock()
                    .expect("verdict queue lock")
                    .pop_front()
                    .unwrap_or_else(|| "pass".to_string());
                ctx.set_variable("verdict".to_string(), serde_json::json!(verdict))?;
                ctx.set_variable(
                    "rework_instructions".to_string(),
                    serde_json::json!("address the review findings"),
                )?;
                Ok(NodeExecutionResult::simple(serde_json::json!(format!(
                    "review:{verdict}"
                ))))
            }
            other => Ok(NodeExecutionResult::simple(serde_json::json!(format!(
                "unexpected agent node {other}"
            )))),
        }
    }
}

/// Confirmation gate stand-in: publishes the next queued user reply as
/// the design_approved variable, defaulting to an approval.
struct ConfirmStub {
    counts: Counts,
    responses: Visits,
}

#[async_trait]
impl NodeHandler for ConfirmStub {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::UserInteraction
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        bump(&self.counts, &ctx.node_id);
        let response = self
            .responses
            .lock()
            .expect("response queue lock")
            .pop_front()
            .unwrap_or_else(|| "approve".to_string());
        ctx.set_variable("design_approved".to_string(), serde_json::json!(response))?;
        Ok(NodeExecutionResult::simple(serde_json::json!(response)))
    }
}

/// Gates script stand-in: publishes the next queued gate outcome the
/// way the real script's output mappings do.
struct GatesStub {
    counts: Counts,
    outcomes: Arc<Mutex<VecDeque<bool>>>,
}

#[async_trait]
impl NodeHandler for GatesStub {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Script
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        bump(&self.counts, &ctx.node_id);
        let passed = self
            .outcomes
            .lock()
            .expect("gate queue lock")
            .pop_front()
            .unwrap_or(true);
        ctx.set_variable("gates_passed".to_string(), serde_json::json!(passed))?;
        ctx.set_variable(
            "gates_output_tail".to_string(),
            serde_json::json!("gate output tail"),
        )?;
        Ok(NodeExecutionResult::simple(
            serde_json::json!({"gates_passed": passed, "output_tail": "gate output tail"}),
        ))
    }
}

struct Fixture {
    counts: Counts,
    handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
}

fn fixture(responses: &[&str], gates: &[bool], verdicts: &[&str]) -> Fixture {
    let counts: Counts = Arc::new(Mutex::new(HashMap::new()));
    let mut reg = HandlerRegistry::new();
    reg.register_defaults(Arc::new(wf_llm::LlmGateway::new()));
    reg.register(Box::new(AgentStub {
        counts: counts.clone(),
        verdicts: Arc::new(Mutex::new(verdicts.iter().map(|v| v.to_string()).collect())),
    }));
    reg.register(Box::new(ConfirmStub {
        counts: counts.clone(),
        responses: Arc::new(Mutex::new(
            responses.iter().map(|v| v.to_string()).collect(),
        )),
    }));
    reg.register(Box::new(GatesStub {
        counts: counts.clone(),
        outcomes: Arc::new(Mutex::new(gates.iter().copied().collect())),
    }));
    Fixture {
        counts,
        handlers: reg.into_arc(),
    }
}

fn options() -> WorkflowExecutionOptions {
    WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: None,
        max_steps: None,
        timeout: None,
        max_execution_time: None,
        enable_checkpoints: Some(false),
        node_timeout: None,
        max_pause_duration: None,
        // Keep the navigation backstop above the revisit budget so the
        // exhaustion case trips the budget guard, not the backstop.
        max_navigation_multiplier: Some(100),
        loop_max_iterations_cap: None,
        // First execution plus three rework rounds.
        cycle_max_revisits_per_node: Some(4),
    }
}

async fn run(fixture: &Fixture) -> WorkflowResult<serde_json::Value> {
    let output = WorkflowExecutor::new()
        .execute_workflow(WorkflowRunRequest {
            workflow_id: wf_types::Id::new(),
            graph: wf_workflow::prebuilt_dev_workflow_graph(),
            options: options(),
            tool_registry: Arc::new(ToolRegistry::new()),
            handlers: Some(fixture.handlers.clone()),
            hooks: Vec::new(),
            resource_registries: None,
            variables: None,
        })
        .await?;
    Ok(output.result)
}

fn assert_counts(fixture: &Fixture, expected: &[(&str, u32)]) {
    for (node, visits) in expected {
        assert_eq!(
            count(&fixture.counts, node),
            *visits,
            "node {node} visit count"
        );
    }
}

#[tokio::test]
async fn happy_path_runs_each_stage_once() {
    let fixture = fixture(&[], &[], &["pass"]);
    let result = run(&fixture).await.expect("happy path completes");
    assert_eq!(result, serde_json::json!("review:pass"));
    assert_counts(
        &fixture,
        &[
            ("design", 1),
            ("confirm", 1),
            ("execute", 1),
            ("gates", 1),
            ("accept", 1),
        ],
    );
}

#[tokio::test]
async fn unapproved_design_returns_to_design_before_execution() {
    let fixture = fixture(&["revise"], &[], &["pass"]);
    run(&fixture).await.expect("revision path completes");
    assert_counts(
        &fixture,
        &[
            ("design", 2),
            ("confirm", 2),
            ("execute", 1),
            ("gates", 1),
            ("accept", 1),
        ],
    );
}

#[tokio::test]
async fn failed_gates_return_to_execution_without_review() {
    let fixture = fixture(&[], &[false], &["pass"]);
    run(&fixture).await.expect("gate retry path completes");
    assert_counts(
        &fixture,
        &[
            ("design", 1),
            ("confirm", 1),
            ("execute", 2),
            ("gates", 2),
            ("accept", 1),
        ],
    );
}

#[tokio::test]
async fn rework_verdict_reruns_execution() {
    let fixture = fixture(&[], &[], &["rework", "pass"]);
    run(&fixture).await.expect("rework path completes");
    assert_counts(
        &fixture,
        &[
            ("design", 1),
            ("confirm", 1),
            ("execute", 2),
            ("gates", 2),
            ("accept", 2),
        ],
    );
}

#[tokio::test]
async fn redesign_verdict_reruns_design_and_confirmation() {
    let fixture = fixture(&[], &[], &["redesign", "pass"]);
    run(&fixture).await.expect("redesign path completes");
    assert_counts(
        &fixture,
        &[
            ("design", 2),
            ("confirm", 2),
            ("execute", 2),
            ("gates", 2),
            ("accept", 2),
        ],
    );
}

#[tokio::test]
async fn invalid_verdict_is_fail_closed_and_budget_bounded() {
    let fixture = fixture(
        &[],
        &[],
        &["banana", "banana", "banana", "banana", "banana", "banana"],
    );
    let err = run(&fixture)
        .await
        .expect_err("an unrecognized verdict must never end the workflow as a pass");
    assert!(
        err.to_string().contains("Infinite loop detected"),
        "budget exhaustion fails loudly, got: {err}"
    );
    assert_counts(&fixture, &[("execute", 4), ("gates", 4), ("accept", 4)]);
}
