use serde::{Deserialize, Serialize};

use crate::agent_execution::AgentExecutionStatus;
use crate::agent_execution::AgentRuntimeConfig;
use crate::agent_execution::IterationRecord;
use crate::checkpoint::agent::AgentStateSnapshot;
use crate::Id;
use crate::Timestamp;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentExecution {
    pub id: Id,
    pub definition_id: Id,
    /// Business version of the definition this run was pinned to, copied
    /// from the live entity at record build time. Absent for unpinned
    /// runs. Display and audit only: checkpoint recovery never reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<String>,
    /// Which executor produced this run. The agent loop is the default, so a
    /// record written by an agent run needs no explicit marker.
    #[serde(default)]
    pub execution_type: crate::execution::ExecutionType,
    pub status: AgentExecutionStatus,
    pub current_iteration: u32,
    pub tool_call_count: u32,
    /// The execution this run was rerun from, when created through the
    /// server rerun path. Lets a new run point back at the run it replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration_history: Option<Vec<IterationRecord>>,
    pub started_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<AgentRuntimeConfig>,
    /// Declarative loop configuration for query/scan and crash recovery
    /// auditing. Mirrors the snapshot `loop_config`; auto-resume reads the
    /// snapshot, never this record as a fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_config: Option<crate::agent_execution::AgentLoopConfig>,
    /// Tool names that failed permanently during the run. Informational
    /// terminal reporting, never loop control.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permanently_failed_tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hierarchy: Option<crate::execution::ExecutionHierarchy>,
    /// Canonical business directory that created the run. `None` marks
    /// legacy records and engine-origin runs (triggers) that predate
    /// ownership stamping; the server boundary treats them as unowned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

impl From<AgentStateSnapshot> for AgentExecution {
    fn from(snapshot: AgentStateSnapshot) -> Self {
        let status =
            serde_json::from_str::<AgentExecutionStatus>(&format!("\"{}\"", snapshot.status))
                .unwrap_or(AgentExecutionStatus::Created);

        Self {
            id: snapshot.agent_loop_id,
            definition_id: String::new(),
            definition_version: snapshot
                .loop_config
                .as_ref()
                .and_then(|config| config.definition_version.clone()),
            execution_type: crate::execution::ExecutionType::Agent,
            rerun_of: None,
            status,
            current_iteration: snapshot.current_iteration,
            tool_call_count: snapshot.tool_call_count,
            iteration_history: None,
            started_at: snapshot.started_at.unwrap_or(0),
            completed_at: snapshot.completed_at,
            error: snapshot.error,
            context: None,
            loop_config: snapshot.loop_config,
            permanently_failed_tools: snapshot.permanently_failed_tools,
            hierarchy: snapshot.hierarchy,
            directory: None,
        }
    }
}
