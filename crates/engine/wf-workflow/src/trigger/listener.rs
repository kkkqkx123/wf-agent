//! Event-driven trigger listener: the orchestration loop.
//!
//! Subscribes to the runtime EventBus and reacts to events by matching them
//! against registered trigger templates. This module only wires the stages
//! together and owns the lifecycle (event loop, dispatch loop, action
//! spawn); each stage has its own module:
//!
//! - [`crate::trigger::matcher`]: which templates are candidates for one event;
//! - [`crate::trigger::arbiter`]: which candidates win their competition scope;
//! - [`crate::trigger::governor`]: whether a winner may fire right now
//!   (re-entrancy guard and `max_triggers` budget);
//! - [`crate::trigger::subscription`]: the event-bus fan-in feeding the loop.
//!
//! The business logic behind a match lives in the ports of
//! [`crate::trigger::ports`] ([`TriggerTemplateRegistry`],
//! [`TriggerActionRunner`] and [`crate::trigger::ports::SubworkflowRunner`]),
//! all implemented by wf-runtime during assembly, so wf-workflow stays
//! decoupled from wf-resource and from concrete trigger business.

use std::sync::Arc;
use std::time::Duration;

/// How often the running listener re-reads the registry's declared event
/// types and grows its subscriptions. Templates registered after this
/// listener started become reachable within one interval.
const SUBSCRIPTION_RESYNC_INTERVAL: Duration = Duration::from_secs(5);

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use wf_common::gate::ConcurrencyGate;
use wf_core::EventBus;
use wf_types::events::{BaseEvent, EventType};
use wf_types::trigger::{TriggerRuntimeLimits, TriggerTemplate};

use crate::trigger::arbiter::arbitrate;
use crate::trigger::governor::{FirePermit, TriggerGovernor};
use crate::trigger::matcher::{candidates, is_cold_start, match_key};
use crate::trigger::ports::{TriggerActionRunner, TriggerTemplateRegistry};
use crate::trigger::subscription::{subscribed_types, EventFanIn};

/// One-line identity of a firing template for logs: its source
/// definition id and business version when it was built from one, so a
/// pinned firing is distinguishable from a live one.
fn template_identity(template: &TriggerTemplate) -> String {
    match (&template.source_id, &template.source_version) {
        (Some(id), Some(version)) => format!("{id}@v{version}"),
        (Some(id), None) => id.to_string(),
        (None, Some(version)) => format!("v{version}"),
        (None, None) => "builtin".to_string(),
    }
}

/// Event types the live registry declares right now. Discovery is
/// execution-less by construction: it only needs the template set's
/// event types, and a pinned template subscribes to the same types as
/// its live source.
fn discover_interested_types(registry: &Arc<dyn TriggerTemplateRegistry>) -> Vec<EventType> {
    let cold_event = BaseEvent {
        id: wf_types::Id::new(),
        r#type: EventType::NodeCustomEvent,
        timestamp: 0,
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: None,
        metadata: None,
    };
    subscribed_types(&registry.templates(&cold_event))
}

/// A matched trigger template and its source event, ready for dispatch.
struct TriggerMatch {
    template: TriggerTemplate,
    event: BaseEvent,
    key: String,
}

/// Listens for events and executes matching trigger templates.
///
/// Matching and dispatch are separated: the event loop receives events and
/// spawns matching tasks, which send `TriggerMatch` values through an
/// internal channel. A dedicated dispatch loop consumes the channel and
/// executes each matched action, keeping the event loop responsive even
/// under heavy template matching load.
///
/// Matching is best-effort: failures are logged, never propagated to the
/// emitting execution. Events are handled concurrently: each matching
/// (execution, template) pair runs in its own task, so the in-flight guard
/// and `max_triggers` budget are meaningful even for events that arrive
/// back-to-back. Idempotency beyond those two limits (e.g. repeated
/// compression requests for the same array version) is the responsibility of
/// the [`TriggerActionRunner`].
#[derive(Clone)]
pub struct TriggerEventListener {
    bus: Arc<EventBus>,
    registry: Arc<dyn TriggerTemplateRegistry>,
    runner: Arc<dyn TriggerActionRunner>,
    /// Re-entrancy guard and firing budget; shared by every clone so a claim
    /// taken during dispatch is released by the action that consumed it.
    governor: Arc<TriggerGovernor>,
    /// Event types with at least one registered template at construction;
    /// the fan-in subscribes a typed channel per type and grows the set
    /// on resync as later registrations declare new types. Empty when no
    /// template declares a parseable type (general-channel fallback).
    interested_types: Vec<EventType>,
    /// Optional concurrency gate bounding concurrent trigger-action
    /// execution. `None` keeps the unbounded behavior.
    concurrency_gate: Option<Arc<ConcurrencyGate>>,
    /// Runtime limits (concurrency + dispatch circuit breaker). Default is
    /// unbounded with no burst cap. Over-limit winners are dropped with a
    /// warning, never queued.
    runtime_limits: TriggerRuntimeLimits,
    shutdown: CancellationToken,
}

impl TriggerEventListener {
    pub fn new(
        bus: Arc<EventBus>,
        registry: Arc<dyn TriggerTemplateRegistry>,
        runner: Arc<dyn TriggerActionRunner>,
        shutdown: CancellationToken,
    ) -> Self {
        let interested_types = discover_interested_types(&registry);
        Self {
            bus,
            registry,
            runner,
            governor: Arc::new(TriggerGovernor::new()),
            interested_types,
            concurrency_gate: None,
            runtime_limits: TriggerRuntimeLimits::default(),
            shutdown,
        }
    }

    /// Bound concurrent trigger-action execution with a shared gate. When
    /// `None` (default), actions spawn unbounded.
    pub fn with_concurrency_gate(mut self, gate: Arc<ConcurrencyGate>) -> Self {
        self.concurrency_gate = Some(gate);
        self
    }

    /// Install `gate` only when no gate exists yet. Production assembly
    /// uses this to supply its default bound after applying explicitly
    /// configured runtime limits, so an operator-configured concurrency
    /// cap always wins over the assembly default.
    pub fn with_default_concurrency_gate_if_absent(mut self, gate: Arc<ConcurrencyGate>) -> Self {
        if self.concurrency_gate.is_none() {
            self.concurrency_gate = Some(gate);
        }
        self
    }

    /// Apply shared runtime limits. `max_concurrent_actions` installs a
    /// concurrency gate when none was set explicitly; the dispatch burst
    /// cap is enforced per event (warn-and-drop, never queued). Absent
    /// values keep the unbounded behavior.
    pub fn with_runtime_limits(mut self, limits: TriggerRuntimeLimits) -> Self {
        if let Some(max) = limits.max_concurrent_actions {
            if self.concurrency_gate.is_none() && max > 0 {
                self.concurrency_gate = Some(Arc::new(ConcurrencyGate::new(max as usize)));
            }
        }
        self.runtime_limits = limits;
        self
    }

    /// Build the event-bus fan-in synchronously on the calling thread.
    ///
    /// The broadcast receivers are created inside `EventFanIn::new`, so once
    /// this returns the bus already counts the subscription: events published
    /// before the loop task first polls stay buffered instead of being lost.
    /// Prefer `run_with_fan_in` with this value over `run` when the spawn
    /// window matters (runtime assembly, cold-start producers).
    pub fn prepare_fan_in(&self) -> EventFanIn {
        EventFanIn::new(&self.bus, &self.interested_types)
    }

    /// Run the listener loop until shutdown is requested.
    ///
    /// Spawns a background dispatch loop that consumes matched templates from
    /// an internal channel. The main event loop stays responsive by offloading
    /// template matching to spawned tasks.
    pub async fn run(&self) {
        let fan_in = self.prepare_fan_in();
        self.run_with_fan_in(fan_in).await
    }

    /// Run the loop over an already-built fan-in (see `prepare_fan_in`).
    /// Event/dispatch separation and best-effort semantics match `run`.
    pub async fn run_with_fan_in(&self, mut fan_in: EventFanIn) {
        let (match_tx, mut match_rx) = mpsc::unbounded_channel::<Vec<TriggerMatch>>();

        // Background dispatch loop: consumes matched results and executes
        // actions. Runs in a separate task so the event loop is never blocked
        // by action execution.
        let listener = self.clone();
        let shutdown = self.shutdown.clone();
        let dispatch_handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => {
                        debug!("TriggerEventListener dispatch loop shutdown");
                        break;
                    }
                    matched = match_rx.recv() => match matched {
                        Some(batch) => {
                            for one in batch {
                                listener.execute_action(one).await;
                            }
                        }
                        None => break,
                    },
                }
            }
        });

        // Fan-in event source: built by the caller via `prepare_fan_in` (one
        // forwarder per registered event type, or the general channel when no
        // template declares a parseable type). The main loop only receives
        // events that at least one template can match.

        // Main event loop: receive events, spawn matching in background tasks.
        // A periodic resync grows the fan-in subscription set with event
        // types that templates registered after construction declare, so
        // late registrations become reachable within one interval.
        let mut resync = tokio::time::interval(SUBSCRIPTION_RESYNC_INTERVAL);
        resync.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let _ = resync.tick().await; // consume the immediate first tick
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => {
                    debug!("TriggerEventListener shutdown requested");
                    break;
                }
                _ = resync.tick() => {
                    let declared = discover_interested_types(&self.registry);
                    let added = fan_in.add_types(&declared);
                    if added > 0 {
                        debug!(
                            added_types = added,
                            "trigger listener subscribed to event types registered after startup"
                        );
                    }
                }
                event = fan_in.recv() => match event {
                    Some(event) => {
                        let tx = match_tx.clone();
                        let listener = self.clone();
                        tokio::spawn(async move {
                            let batch = listener.select_templates(&event);
                            if !batch.is_empty() {
                                let _ = tx.send(batch);
                            }
                        });
                    }
                    None => break,
                },
            }
        }

        // Drop the sender to close the channel, then wait for the dispatch
        // loop to finish processing in-flight matches.
        drop(match_tx);
        let _ = dispatch_handle.await;
    }

    /// Run the pipeline for one event: candidate matching, scope
    /// arbitration, then mapping the winners to dispatchable matches.
    fn select_templates(&self, event: &BaseEvent) -> Vec<TriggerMatch> {
        let templates = self.registry.templates(event);
        let winners = arbitrate(&candidates(&templates, event), event, &self.runtime_limits);
        if winners.is_empty() {
            self.log_no_match(&templates, event);
            return Vec::new();
        }
        winners
            .into_iter()
            .map(|template| self.dispatchable(template, event))
            .collect()
    }

    /// Turn one winner into its dispatch match.
    ///
    /// The builtin compression route keys below the template: its idempotency
    /// unit is one (target array, emission version), so concurrent requests
    /// for different versions of one execution must not share the governor's
    /// in-flight slot. Same-version duplicates keep one key and the loser is
    /// dropped exactly like the pipeline's own claim race would drop it.
    fn dispatchable(&self, template: TriggerTemplate, event: &BaseEvent) -> TriggerMatch {
        let key = match_key(event, &template.name);
        let key = if template.action.as_ref().is_some_and(|action| {
            matches!(
                action,
                wf_types::trigger::TriggerAction::ExecuteContextCompression {}
            )
        }) {
            compression_dispatch_key(event, &key)
        } else {
            key
        };
        TriggerMatch {
            template,
            event: event.clone(),
            key,
        }
    }

    /// Debug-log only events that have templates configured for their type,
    /// so an unrelated high-volume event never adds noise.
    fn log_no_match(&self, templates: &[TriggerTemplate], event: &BaseEvent) {
        let type_configured = templates.iter().any(|t| {
            t.condition
                .as_ref()
                .is_some_and(|c| c.event_type == event.r#type.as_str())
        });
        if !type_configured {
            return;
        }
        match event.execution_id.as_ref() {
            Some(execution_id) => debug!(
                "No trigger template matched event {} for execution {}",
                event.r#type.as_str(),
                execution_id
            ),
            None => debug!(
                "No trigger template matched execution-less event {}",
                event.r#type.as_str(),
            ),
        }
    }

    /// Execute a matched trigger action: claim a fire permit from the
    /// governor, then spawn the action runner. The permit key is the
    /// matcher's dispatch key, so the budget is per-execution
    /// (`execution_id:template`) for execution-scoped events and per-fire
    /// (`fire_id`, falling back to `template:timestamp`) for execution-less
    /// creation events.
    async fn execute_action(&self, matched: TriggerMatch) {
        let TriggerMatch {
            template,
            event,
            key,
        } = matched;

        // Defense in depth: execution-less events must only drive cold-start
        // actions (candidate matching already filters, but templates can be
        // registered around validation).
        if event.execution_id.is_none() && !is_cold_start(&template) {
            warn!(
                "Trigger '{}' dropped execution-less event {} at dispatch: non-creation action needs an execution_id (validation was bypassed)",
                template.name,
                event.r#type.as_str(),
            );
            return;
        }
        let scope_label = event
            .execution_id
            .clone()
            .unwrap_or_else(|| match_key(&event, &template.name));

        match self.governor.request(&key, template.max_triggers) {
            FirePermit::AlreadyRunning => {
                debug!(
                    "Trigger '{}' already running for {}, skipping",
                    template.name, scope_label
                );
                return;
            }
            FirePermit::BudgetExhausted => {
                debug!(
                    "Trigger '{}' reached max_triggers ({}) for {}, skipping",
                    template.name,
                    template.max_triggers.unwrap_or_default(),
                    scope_label
                );
                return;
            }
            FirePermit::Granted => {}
        }

        let listener = self.clone();
        let shutdown = self.shutdown.clone();
        let gate = self.concurrency_gate.clone();
        tokio::spawn(async move {
            // Concurrency gate: wait for a permit before running (queued
            // triggers hold their in-flight slot). No gate keeps the action
            // unbounded.
            let _permit = match gate {
                Some(gate) => match gate.acquire_wait().await {
                    Ok(permit) => Some(permit),
                    Err(e) => {
                        warn!(
                            "Trigger '{}' rejected by concurrency gate: {}",
                            template.name, e
                        );
                        listener.governor.release(&key);
                        return;
                    }
                },
                None => None,
            };
            let run = listener.runner.run(&template, &event);
            tokio::select! {
                outcome = run => {
                    if let Err(e) = outcome {
                        warn!(
                            "Trigger '{}' ({}) failed: {}",
                            template.name,
                            template_identity(&template),
                            e
                        );
                    }
                }
                _ = shutdown.cancelled() => {
                    debug!(
                        "Trigger '{}' ({}) aborted at shutdown",
                        template.name,
                        template_identity(&template)
                    );
                }
            }
            listener.governor.release(&key);
        });
    }
}

/// Dispatch key for one builtin compression handoff: the generic
/// (execution, template) key refined by the (target array, emission version)
/// the pipeline claims on. Events without a parseable anchor fall back to
/// the generic key (the runner then skips the snapshot-less handoff).
fn compression_dispatch_key(event: &BaseEvent, base_key: &str) -> String {
    let anchor = event.metadata.as_ref().and_then(|meta| {
        let target = meta
            .get(wf_execution_shared::KEY_TARGET_CONTEXT_ID)?
            .as_str()?;
        let version = meta.get(wf_execution_shared::KEY_ARRAY_VERSION)?.as_u64()?;
        Some(format!("{target}#{version}"))
    });
    match anchor {
        Some(anchor) => format!("{base_key}:{anchor}"),
        None => base_key.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use tokio::sync::Semaphore;
    use wf_types::trigger::TriggerDispatchMode;

    use crate::error::{WorkflowError, WorkflowResult};
    use crate::trigger::test_fixtures::*;

    /// Counts action runs, optionally failing for one event type and
    /// optionally blocking each run until a permit is handed out.
    struct RecordingRunner {
        started: Arc<AtomicU32>,
        calls: Arc<AtomicU32>,
        abort_on_event_type: Option<String>,
        hold: Option<Arc<Semaphore>>,
    }

    impl RecordingRunner {
        fn new() -> Self {
            Self {
                started: Arc::new(AtomicU32::new(0)),
                calls: Arc::new(AtomicU32::new(0)),
                abort_on_event_type: None,
                hold: None,
            }
        }

        /// Every run blocks until a permit is added to the returned
        /// semaphore, so tests control when actions finish.
        fn held(hold: Arc<Semaphore>) -> Self {
            Self {
                hold: Some(hold),
                ..Self::new()
            }
        }
    }

    #[async_trait]
    impl TriggerActionRunner for RecordingRunner {
        async fn run(&self, _template: &TriggerTemplate, event: &BaseEvent) -> WorkflowResult<()> {
            self.started.fetch_add(1, Ordering::SeqCst);
            if let Some(hold) = &self.hold {
                let Ok(permit) = hold.acquire().await else {
                    return Ok(());
                };
                drop(permit);
            }
            if self
                .abort_on_event_type
                .as_deref()
                .is_some_and(|t| t == event.r#type.as_str())
            {
                return Err(WorkflowError::TriggerError("runner failure".to_string()));
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct StaticRegistry(Vec<TriggerTemplate>);

    impl TriggerTemplateRegistry for StaticRegistry {
        fn templates(&self, _event: &BaseEvent) -> Vec<TriggerTemplate> {
            self.0.clone()
        }
    }

    fn start_listener(
        bus: &Arc<EventBus>,
        registry: Arc<dyn TriggerTemplateRegistry>,
        runner: Arc<dyn TriggerActionRunner>,
    ) -> Arc<TriggerEventListener> {
        let listener = Arc::new(TriggerEventListener::new(
            bus.clone(),
            registry,
            runner,
            CancellationToken::new(),
        ));
        // Mirror production wiring: the subscription is built synchronously
        // before the loop task spawns, so the bus already counts receivers.
        let fan_in = listener.prepare_fan_in();
        tokio::spawn({
            let listener = listener.clone();
            async move { listener.run_with_fan_in(fan_in).await }
        });
        listener
    }

    /// The listener's subscription is created when its spawned task first
    /// polls; publishing before that loses the event. Wait until the bus
    /// sees the expected number of receivers before publishing. Bounded: a
    /// wrong expectation must fail loudly instead of spinning forever.
    ///
    /// The listener subscribes typed channels when templates declare
    /// parseable event types, so the total (general + typed) count is
    /// observed: `receiver_count` only covers the general channel and
    /// stays zero for typed-only subscriptions.
    async fn wait_for_listener(bus: &EventBus, expected_receivers: usize) {
        assert!(
            wf_common::poll_until(Duration::from_millis(10), Duration::from_secs(2), || {
                let matched = bus.total_receiver_count() >= expected_receivers;
                async move { matched }
            },)
            .await,
            "expected {expected_receivers} receivers within 2s, got {}",
            bus.total_receiver_count()
        );
    }

    /// Poll a condition until it holds (2s budget) so async assertions do
    /// not depend on fixed sleeps.
    async fn wait_until(cond: impl Fn() -> bool) {
        assert!(
            wf_common::poll_until(Duration::from_millis(10), Duration::from_secs(2), || {
                let matched = cond();
                async move { matched }
            },)
            .await,
            "condition not met within 2s"
        );
    }

    fn listener_for(templates: Vec<TriggerTemplate>) -> TriggerEventListener {
        TriggerEventListener::new(
            Arc::new(EventBus::new(4)),
            Arc::new(StaticRegistry(templates)),
            Arc::new(RecordingRunner::new()),
            CancellationToken::new(),
        )
    }

    fn match_names(matches: &[TriggerMatch]) -> Vec<&str> {
        matches.iter().map(|m| m.template.name.as_str()).collect()
    }

    #[tokio::test]
    async fn subscription_exists_before_loop_first_poll() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                0,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        start_listener(&bus, registry, runner);
        assert!(
            bus.total_receiver_count() >= 1,
            "subscription must exist synchronously after start (got {})",
            bus.total_receiver_count()
        );
    }

    #[tokio::test]
    async fn matching_event_runs_runner_once() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                0,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(base_event(EventType::NodeCompleted, "exec-1"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn event_without_matching_template_skips_runner() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                0,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(base_event(EventType::TokenLimitExceeded, "exec-2"))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no match -> no run");
    }

    #[tokio::test]
    async fn failing_runner_is_logged_and_never_stops_the_listener() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                0,
            )]));
        let runner = Arc::new(RecordingRunner {
            abort_on_event_type: Some("NODE_COMPLETED".to_string()),
            ..RecordingRunner::new()
        });
        let started = runner.started.clone();
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(base_event(EventType::NodeCompleted, "exec-f"))
            .unwrap();
        wait_until(|| started.load(Ordering::SeqCst) == 1).await;
        // The failure is swallowed by the listener, and the next execution is
        // still served: the failing pair released its permit.
        bus.publish(base_event(EventType::NodeCompleted, "exec-g"))
            .unwrap();
        wait_until(|| started.load(Ordering::SeqCst) == 2).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "failures never count as runs"
        );
    }

    #[tokio::test]
    async fn duplicate_event_is_skipped_while_in_flight_and_releases_afterwards() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                0,
            )]));
        // The action blocks until the test hands out a permit, so the second
        // duplicate is guaranteed to arrive while the first run is in flight.
        let hold = Arc::new(Semaphore::new(0));
        let runner = Arc::new(RecordingRunner::held(hold.clone()));
        let started = runner.started.clone();
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(base_event(EventType::NodeCompleted, "exec-4"))
            .unwrap();
        wait_until(|| started.load(Ordering::SeqCst) == 1).await;
        bus.publish(base_event(EventType::NodeCompleted, "exec-4"))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "re-entrancy must be prevented while a run is in flight"
        );

        // Let the first run finish: the same (execution, trigger) pair must be
        // claimable again afterwards.
        hold.add_permits(1);
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        bus.publish(base_event(EventType::NodeCompleted, "exec-4"))
            .unwrap();
        hold.add_permits(1);
        wait_until(|| calls.load(Ordering::SeqCst) == 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn max_triggers_limits_per_template() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                1,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        // Sequential (non-concurrent) events: the second event for the same
        // execution must be dropped by the per-execution max_triggers=1
        // budget.
        bus.publish(base_event(EventType::NodeCompleted, "exec-5"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        bus.publish(base_event(EventType::NodeCompleted, "exec-5"))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "max_triggers must cap runs"
        );
    }

    #[tokio::test]
    async fn max_triggers_budget_is_per_execution() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![event_template(
                "t1",
                "NODE_COMPLETED",
                1,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(base_event(EventType::NodeCompleted, "exec-a"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        bus.publish(base_event(EventType::NodeCompleted, "exec-b"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 2).await;

        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "independent executions must not share the budget"
        );
    }

    #[tokio::test]
    async fn execution_less_creation_event_runs_runner() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![creation_template(
                "fresh", "nightly", 0,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        bus.publish(execution_less_event("nightly", "nightly:7"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn creation_budget_is_per_fire_id() {
        let bus = Arc::new(EventBus::new(64));
        let registry: Arc<dyn TriggerTemplateRegistry> =
            Arc::new(StaticRegistry(vec![creation_template(
                "fresh", "nightly", 1,
            )]));
        let runner = Arc::new(RecordingRunner::new());
        let calls = runner.calls.clone();
        start_listener(&bus, registry, runner.clone());
        wait_for_listener(&bus, 1).await;

        // Same fire replayed: the per-fire max_triggers=1 budget drops the
        // second delivery (the sleep lets the first run release its in-flight
        // slot, so only the budget can be responsible).
        bus.publish(execution_less_event("nightly", "nightly:8"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 1).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        bus.publish(execution_less_event("nightly", "nightly:8"))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "same fire_id must share the budget"
        );
        // A new fire gets a fresh budget.
        bus.publish(execution_less_event("nightly", "nightly:9"))
            .unwrap();
        wait_until(|| calls.load(Ordering::SeqCst) == 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn builtin_compression_dispatch_key_is_per_version() {
        use wf_types::trigger::TriggerAction;
        let mut builtin = event_template(
            "builtin-context-compression",
            "CONTEXT_COMPRESSION_REQUESTED",
            0,
        );
        builtin.action = Some(TriggerAction::ExecuteContextCompression {});
        let listener = listener_for(vec![builtin]);
        let routed = |version: u64| {
            let mut event = base_event(EventType::ContextCompressionRequested, "exec-1");
            event.metadata = Some(std::collections::HashMap::from([
                (
                    wf_execution_shared::KEY_TARGET_CONTEXT_ID.to_string(),
                    serde_json::json!("chat"),
                ),
                (
                    wf_execution_shared::KEY_ARRAY_VERSION.to_string(),
                    serde_json::json!(version),
                ),
            ]));
            event
        };
        // Same version shares one key (duplicate handoffs contend on the
        // governor exactly like they would on the pipeline claim).
        let first = listener.select_templates(&routed(7));
        let same = listener.select_templates(&routed(7));
        assert_eq!(match_names(&first), vec!["builtin-context-compression"]);
        assert_eq!(first[0].key, same[0].key);
        assert!(
            first[0].key.ends_with(":chat#7"),
            "key must carry target and version, got {}",
            first[0].key
        );
        // A newer version of the same execution keys independently, so
        // concurrent versions never share an in-flight slot.
        let newer = listener.select_templates(&routed(8));
        assert_ne!(first[0].key, newer[0].key);
    }

    #[test]
    fn execution_less_event_selects_only_the_cold_start_winner() {
        // The execution-scoped template never becomes a candidate for an
        // execution-less event, so the surviving cold-start template wins its
        // scope alone and carries the per-fire dispatch key.
        let listener = listener_for(vec![
            scoped_custom_template("scoped", "nightly"),
            creation_template("fresh", "nightly", 0),
        ]);
        let winners = listener.select_templates(&execution_less_event("nightly", "nightly:1"));
        assert_eq!(match_names(&winners), vec!["fresh"]);
        assert_eq!(winners[0].key, "nightly:1:fresh");

        // Two execution-scoped subscribers in the same unique scope collide:
        // the scope is dropped loudly instead of picking one.
        let listener = listener_for(vec![
            scoped_custom_template("scoped", "nightly"),
            scoped_custom_template("other", "nightly"),
        ]);
        assert!(listener
            .select_templates(&base_event(EventType::NodeCustomEvent, "exec-1"))
            .is_empty());
    }

    #[test]
    fn disjoint_prefix_scopes_each_keep_a_winner() {
        let mut a = event_template("a", "NODE_COMPLETED", 0);
        a.condition.as_mut().expect("condition").execution_prefix = Some("exec-a-".to_string());
        let mut b = event_template("b", "NODE_COMPLETED", 0);
        b.condition.as_mut().expect("condition").execution_prefix = Some("exec-b-".to_string());
        let listener = listener_for(vec![a, b]);
        let winners = listener.select_templates(&base_event(EventType::NodeCompleted, "exec-a-1"));
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].template.name, "a");
    }

    #[test]
    fn best_win_scope_selects_highest_explicit_priority() {
        let mut low = event_template("low", "NODE_COMPLETED", 0);
        low.priority = Some(1);
        low.dispatch_mode = Some(TriggerDispatchMode::BestWin);
        let mut high = event_template("high", "NODE_COMPLETED", 0);
        high.priority = Some(5);
        high.dispatch_mode = Some(TriggerDispatchMode::BestWin);
        let listener = listener_for(vec![low, high]);
        let winners = listener.select_templates(&base_event(EventType::NodeCompleted, "e1"));
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].template.name, "high");
    }
}
