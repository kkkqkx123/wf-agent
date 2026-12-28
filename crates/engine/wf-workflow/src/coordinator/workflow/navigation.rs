use wf_core::EventBus;
use wf_execution_shared::types::state_manager::StateManager;

use crate::entity::WorkflowExecutionEntity;
use crate::error::WorkflowResult;
use crate::state::WorkflowExecutionStateSnapshot;

use super::WorkflowCoordinator;

/// How the main loop should proceed after evaluating one node dispatch.
pub(super) enum NodeDispatch {
    Execute,
    Skip,
    Terminal,
}

impl WorkflowCoordinator {
    /// Loop-aware navigation backstop. Tracks two separate counters:
    ///
    /// 1. **`navigation_count`**: Counts node navigations *outside* any loop
    ///    body. Free cycles without a LOOP_START node also accumulate here
    ///    and trip the detector once they exceed the budget, so the counter
    ///    stays a global safety net for data-driven handoffs as well.
    ///
    /// 2. **`loop_navigation_count`**: Counts node navigations *inside* the
    ///    current loop body. Reset on every LOOP_START or LOOP_END visit.
    ///    This catches loops whose body alone is too large relative to the
    ///    graph size (e.g., a loop body with 100 nodes and a multiplier of 5
    ///    would trigger at 500 iterations within a single pass).
    ///
    /// Whether the coordinator is inside a loop body is derived from the
    /// loop state stack on every visit, not tracked with a separate flag:
    /// navigation and loop state share one source of truth, so a LOOP_START
    /// visit before the handler pushes the state counts as outside, and a
    /// LOOP_END visit before the handler pops it counts as inside.
    ///
    /// Both counters use `total_node_count * max_navigation_multiplier` as
    /// the budget. A zero multiplier explicitly disables the backstop (the
    /// guard never fires); the per-node revisit budget stays independent.
    /// Per-node revisit counts bound free cycles more directly.
    pub(super) fn check_navigation_backstop(&mut self, node_id: &str) -> WorkflowResult<()> {
        let node_type = self
            .traversal
            .get_node(node_id)
            .map(|n| n.node_type.as_str());

        // Reset the loop-local counter on loop boundary visits. Whether
        // the visit itself counts as inside the loop is derived from the
        // loop state stack below, so navigation never disagrees with loop
        // state about the current scope.
        if matches!(node_type, Some("LOOP_START" | "LOOP_END")) {
            self.loop_navigation_count = 0;
        }

        let in_loop_body = !crate::loop_state::try_stack(&self.ctx.variables)?.is_empty();

        if in_loop_body {
            self.loop_navigation_count += 1;
            let max_allowed = self.total_node_count * self.max_navigation_multiplier;
            if self.loop_navigation_count > max_allowed && max_allowed > 0 {
                return Err(crate::error::WorkflowError::CoordinatorError(format!(
                    "Loop body exceeded navigation limit: {} node visits (max {} = {} nodes x {})",
                    self.loop_navigation_count,
                    max_allowed,
                    self.total_node_count,
                    self.max_navigation_multiplier
                )));
            }
        } else {
            self.navigation_count += 1;
            let max_allowed = self.total_node_count * self.max_navigation_multiplier;
            if self.navigation_count > max_allowed && max_allowed > 0 {
                return Err(crate::error::WorkflowError::CoordinatorError(format!(
                    "Infinite loop detected: {} navigations exceeded max {} ({} nodes x {})",
                    self.navigation_count,
                    max_allowed,
                    self.total_node_count,
                    self.max_navigation_multiplier
                )));
            }
        }
        Ok(())
    }

    /// Completed-node skip decision. Loop iterations legitimately re-visit
    /// completed nodes: a completed node re-executes when a loop is active
    /// and the node belongs to an earlier iteration (missing from the current
    /// iteration's completion list) or is a loop control node
    /// (LOOP_START/LOOP_END, always idempotent). Free cycles without a loop
    /// frame re-execute while the per-node revisit budget lasts, so a
    /// receiver can ask a sender to answer again. Completed-node skipping
    /// otherwise applies (checkpoint resume semantics).
    pub(super) async fn skip_completed_node(
        &mut self,
        entity: &WorkflowExecutionEntity,
        event_bus: Option<&EventBus>,
        node_id: &str,
    ) -> WorkflowResult<NodeDispatch> {
        let top_loop =
            crate::loop_state::current_loop(&self.ctx.variables)?.filter(|s| !s.loop_id.is_empty());
        let is_loop_control = self
            .traversal
            .get_node(node_id)
            .is_some_and(|n| matches!(n.node_type.as_str(), "LOOP_START" | "LOOP_END"));
        let reexec_in_loop = top_loop
            .as_ref()
            .is_some_and(|s| is_loop_control || !s.iteration_nodes.iter().any(|n| n == node_id));
        if self.completed_nodes.iter().any(|n| n == node_id) && !reexec_in_loop {
            // Restored nodes skip unconditionally: replaying a previous run
            // is never a free-cycle revisit, so the budget gate does not
            // apply. Nodes completed in this run keep the revisit behavior.
            if !self.restored_nodes.contains(node_id) {
                let visits = self.node_visit_counts.get(node_id).copied().unwrap_or(0);
                let budget = self.cycle_max_revisits_per_node.max(1);
                if visits < budget {
                    return Ok(NodeDispatch::Execute);
                }
            }
            // A repeated skip with no execution in between cannot make
            // progress: the run would cycle through skips forever (the
            // navigation backstop cannot help when disabled, and max_steps
            // only counts executions). Report loudly instead of hanging.
            if !self.skip_seen.insert(node_id.to_string()) {
                return Err(crate::error::WorkflowError::CoordinatorError(format!(
                    "Infinite loop detected: node '{node_id}' was skipped twice with no execution in between; the run cycles through completed-node skips without progress"
                )));
            }
            self.emit_event(
                event_bus,
                wf_types::events::EventType::NodeSkipped,
                entity,
                &serde_json::json!({
                    "node_id": node_id,
                    "reason": "already_completed",
                }),
            )
            .await;
            return match self.determine_next_node_without_output().await? {
                Some(next) => {
                    self.current_node_id = Some(next);
                    Ok(NodeDispatch::Skip)
                }
                None => Ok(NodeDispatch::Terminal),
            };
        }
        Ok(NodeDispatch::Execute)
    }

    /// Snapshot of the owned entity's execution state.
    pub async fn state_snapshot(&self) -> WorkflowResult<WorkflowExecutionStateSnapshot> {
        let entity = self.entity.as_ref().ok_or_else(|| {
            crate::error::WorkflowError::CoordinatorError(
                "Entity not set on WorkflowCoordinator".to_string(),
            )
        })?;
        Ok(entity.state.read().await.create_snapshot().await?)
    }
}
