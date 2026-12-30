//! Explicit bootstrap assembly phases and the assembly ledger.
//!
//! `bootstrap_inner` assembles the runtime in a fixed, ordered sequence of
//! phases. Recording which phases completed lets teardown mirror assembly
//! exactly: [`Runtime::shutdown`](super::Runtime::shutdown) walks the completed
//! ledger in reverse and releases each phase's resources, so nothing installed
//! outlives its phase and nothing unassembled is torn down.

/// Ordered assembly phases of the bootstrap pipeline.
///
/// The declaration order is the assembly order. Teardown runs the completed
/// phases in reverse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BootstrapPhase {
    /// Mode detection, logging and configuration resolution.
    Foundation,
    /// Storage backends, vector/keyword indexes, checkpoint store, registries.
    Storage,
    /// Foundation services: skills, MCP, ACP, event/signal buses, hooks.
    Services,
    /// Tooling: sandbox, shell, code-context, metrics, tool registry and the
    /// local/remote/computer/browser tool surfaces.
    Tooling,
    /// LLM gateway, plugin engine, resource registration and persisted
    /// definition hydration.
    ModelAndResources,
    /// Agent/workflow execution dispatch and the composite callback.
    ExecutionDispatch,
    /// Event-driven trigger subsystem.
    TriggerSubsystem,
    /// File-checkpoint stack, workspace collaboration and final assembly.
    FileCheckpoint,
}

impl BootstrapPhase {
    /// Every phase in assembly order.
    pub const ORDER: [BootstrapPhase; 8] = [
        BootstrapPhase::Foundation,
        BootstrapPhase::Storage,
        BootstrapPhase::Services,
        BootstrapPhase::Tooling,
        BootstrapPhase::ModelAndResources,
        BootstrapPhase::ExecutionDispatch,
        BootstrapPhase::TriggerSubsystem,
        BootstrapPhase::FileCheckpoint,
    ];

    /// Stable label used in diagnostics.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn as_str(&self) -> &'static str {
        match self {
            BootstrapPhase::Foundation => "foundation",
            BootstrapPhase::Storage => "storage",
            BootstrapPhase::Services => "services",
            BootstrapPhase::Tooling => "tooling",
            BootstrapPhase::ModelAndResources => "model_and_resources",
            BootstrapPhase::ExecutionDispatch => "execution_dispatch",
            BootstrapPhase::TriggerSubsystem => "trigger_subsystem",
            BootstrapPhase::FileCheckpoint => "file_checkpoint",
        }
    }
}

/// Records which assembly phases completed, so teardown can mirror assembly.
#[derive(Debug, Default, Clone)]
pub struct AssemblyLedger {
    completed: Vec<BootstrapPhase>,
}

impl AssemblyLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks a phase as fully assembled. Idempotent; keeps assembly order.
    pub fn mark_complete(&mut self, phase: BootstrapPhase) {
        if !self.completed.contains(&phase) {
            self.completed.push(phase);
        }
    }

    /// True when `phase` completed assembly.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_complete(&self, phase: BootstrapPhase) -> bool {
        self.completed.contains(&phase)
    }

    /// Completed phases in reverse assembly order, for symmetric teardown.
    ///
    /// When nothing was recorded (defensive fallback), the full phase order is
    /// returned reversed so a runtime is always torn down completely.
    pub fn teardown_order(&self) -> Vec<BootstrapPhase> {
        if self.completed.is_empty() {
            let mut all = BootstrapPhase::ORDER.to_vec();
            all.reverse();
            return all;
        }
        let mut order = self.completed.clone();
        order.reverse();
        order
    }

    /// Completed phases in assembly order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn completed(&self) -> &[BootstrapPhase] {
        &self.completed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_complete_is_idempotent_and_ordered() {
        let mut ledger = AssemblyLedger::new();
        ledger.mark_complete(BootstrapPhase::Foundation);
        ledger.mark_complete(BootstrapPhase::Storage);
        ledger.mark_complete(BootstrapPhase::Foundation);
        assert_eq!(
            ledger.completed(),
            &[BootstrapPhase::Foundation, BootstrapPhase::Storage]
        );
        assert!(ledger.is_complete(BootstrapPhase::Storage));
        assert!(!ledger.is_complete(BootstrapPhase::TriggerSubsystem));
    }

    #[test]
    fn teardown_order_reverses_completed_phases() {
        let mut ledger = AssemblyLedger::new();
        for phase in [
            BootstrapPhase::Foundation,
            BootstrapPhase::Storage,
            BootstrapPhase::Services,
        ] {
            ledger.mark_complete(phase);
        }
        assert_eq!(
            ledger.teardown_order(),
            vec![
                BootstrapPhase::Services,
                BootstrapPhase::Storage,
                BootstrapPhase::Foundation,
            ]
        );
    }

    #[test]
    fn empty_ledger_falls_back_to_full_reverse_order() {
        let ledger = AssemblyLedger::new();
        let order = ledger.teardown_order();
        assert_eq!(order.len(), BootstrapPhase::ORDER.len());
        assert_eq!(order.first(), Some(&BootstrapPhase::FileCheckpoint));
        assert_eq!(order.last(), Some(&BootstrapPhase::Foundation));
    }
}
