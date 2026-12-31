//! Event-bus plumbing for the trigger listener: which event types are worth
//! subscribing to, and the fan-in that merges those subscriptions into the
//! single stream the listener loop reads.
//!
//! Kept separate from the listener so the subscription policy (typed channels
//! per event type, general-channel fallback, lag reporting) lives in one
//! place.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::mpsc;
use tracing::warn;
use wf_core::error::EventError;
use wf_core::event::{Subscription, TypedSubscription};
use wf_core::EventBus;
use wf_types::events::{BaseEvent, EventType};
use wf_types::trigger::TriggerTemplate;

/// Event types that at least one registered template can match, deduplicated
/// in registration order. A template whose `event_type` does not parse into a
/// known [`EventType`] forces the general-channel fallback (empty result) so
/// a template registered around load-time validation (which rejects unknown
/// types) keeps its previous delivery behavior instead of silently missing.
/// There is no wildcard subscription: an empty result always means a bypassed
/// validation, never an explicit opt-in.
pub(crate) fn subscribed_types(templates: &[TriggerTemplate]) -> Vec<EventType> {
    let mut seen = HashSet::new();
    let mut types = Vec::new();
    for template in templates {
        let Some(condition) = &template.condition else {
            continue;
        };
        if !seen.insert(condition.event_type.clone()) {
            continue;
        }
        match condition.event_type.parse::<EventType>() {
            Ok(event_type) => types.push(event_type),
            Err(e) => {
                warn!(
                    "Trigger template event_type '{}' is not a known event type: {}; falling back to the general event channel",
                    condition.event_type, e
                );
                return Vec::new();
            }
        }
    }
    types
}

/// One event subscription that the fan-in can drain, shared by the general
/// and the typed channel.
#[async_trait]
trait EventStream: Send {
    async fn next_event(&mut self) -> Result<BaseEvent, EventError>;
}

#[async_trait]
impl EventStream for Subscription {
    async fn next_event(&mut self) -> Result<BaseEvent, EventError> {
        self.recv().await
    }
}

#[async_trait]
impl EventStream for TypedSubscription {
    async fn next_event(&mut self) -> Result<BaseEvent, EventError> {
        self.recv().await
    }
}

/// One stream merging every event channel the listener cares about.
///
/// A forwarder task per subscription copies events into the shared channel,
/// so the listener loop reads a single source regardless of how many event
/// types are involved. Dropping the fan-in closes the channel and ends the
/// forwarders.
///
/// Build this on the calling thread before spawning the listener loop: the
/// broadcast receivers are created synchronously inside `new`, so events
/// published right after construction are buffered and never lost in the
/// spawn window.
///
/// Subscriptions only grow: [`Self::add_types`] appends channels for event
/// types that templates registered after construction declare, and never
/// removes any. A type whose templates all disappeared keeps its channel;
/// the matcher simply finds no live template for those events.
pub struct EventFanIn {
    bus: Arc<EventBus>,
    /// Types with a live typed forwarder. Empty in general-channel mode.
    subscribed: HashSet<EventType>,
    /// General-channel mode (no template declared a parseable type at
    /// construction): every event already arrives, so growth is a no-op.
    general: bool,
    /// Held so the forwarders always have a live peer; the fan-in is closed
    /// by dropping the whole value.
    _sender: mpsc::UnboundedSender<BaseEvent>,
    receiver: mpsc::UnboundedReceiver<BaseEvent>,
}

impl EventFanIn {
    /// Subscribe `bus` to `interested_types` (typed channels) or to the
    /// general channel when the list is empty, and spawn the forwarders.
    pub(crate) fn new(bus: &Arc<EventBus>, interested_types: &[EventType]) -> Self {
        let (sender, receiver) = mpsc::unbounded_channel::<BaseEvent>();
        let mut subscribed = HashSet::new();
        let general = interested_types.is_empty();
        if general {
            spawn_forwarder(bus.subscribe(), sender.clone(), None);
        } else {
            for event_type in interested_types {
                spawn_forwarder(
                    bus.subscribe_typed(event_type.clone()),
                    sender.clone(),
                    Some(event_type.clone()),
                );
                subscribed.insert(event_type.clone());
            }
        }
        Self {
            bus: bus.clone(),
            subscribed,
            general,
            _sender: sender,
            receiver,
        }
    }

    /// Subscribe typed channels for every type not already subscribed and
    /// return how many were added. No-op (returns 0) in general-channel
    /// mode, where every type already arrives.
    pub(crate) fn add_types(&mut self, types: &[EventType]) -> usize {
        if self.general {
            return 0;
        }
        let mut added = 0;
        for event_type in types {
            if self.subscribed.insert(event_type.clone()) {
                spawn_forwarder(
                    self.bus.subscribe_typed(event_type.clone()),
                    self._sender.clone(),
                    Some(event_type.clone()),
                );
                added += 1;
            }
        }
        added
    }

    /// Next event, or `None` once the fan-in has been closed.
    pub(crate) async fn recv(&mut self) -> Option<BaseEvent> {
        self.receiver.recv().await
    }
}

/// Minimum spacing between lag summary reports from one forwarder.
const LAG_REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Copy one subscription into the fan-in channel until it ends. Lagged
/// events are dropped (delivery is at-most-once), but the drop is
/// observable: each lag episode adds its skipped count to a per-forwarder
/// cumulative total, reported in a summary warning at most once per
/// [`LAG_REPORT_INTERVAL`] with the channel label and both the interval
/// and cumulative dropped counts.
fn spawn_forwarder<S: EventStream + 'static>(
    mut subscription: S,
    sender: mpsc::UnboundedSender<BaseEvent>,
    event_type: Option<EventType>,
) {
    tokio::spawn(async move {
        let mut dropped_total: u64 = 0;
        let mut dropped_since_report: u64 = 0;
        let mut last_report: Option<Instant> = None;
        loop {
            match subscription.next_event().await {
                Ok(event) => {
                    if sender.send(event).is_err() {
                        break;
                    }
                }
                Err(EventError::Lagged(skipped)) => {
                    dropped_total += skipped;
                    dropped_since_report += skipped;
                    let due = last_report.is_none_or(|at| at.elapsed() >= LAG_REPORT_INTERVAL);
                    if due {
                        let label = event_type.as_ref().map(|t| t.as_str()).unwrap_or("general");
                        warn!(
                            event_type = label,
                            category = event_type
                                .as_ref()
                                .map(|t| t.category().as_str())
                                .unwrap_or("general"),
                            dropped_since_last_report = dropped_since_report,
                            dropped_total = dropped_total,
                            "trigger listener lagged behind the event bus; events dropped (at-most-once delivery)"
                        );
                        dropped_since_report = 0;
                        last_report = Some(Instant::now());
                    }
                    continue;
                }
                Err(_) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::trigger::test_fixtures::{base_event, event_template};

    #[test]
    fn subscribed_types_are_deduplicated_in_registration_order() {
        let templates = vec![
            event_template("a", "NODE_COMPLETED", 0),
            event_template("b", "NODE_COMPLETED", 0),
            event_template("c", "NODE_FAILED", 0),
        ];
        let types = subscribed_types(&templates);
        assert_eq!(
            types.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
            vec!["NODE_COMPLETED", "NODE_FAILED"]
        );
    }

    #[test]
    fn unparseable_event_type_falls_back_to_the_general_channel() {
        let mut odd = event_template("odd", "NODE_COMPLETED", 0);
        odd.condition.as_mut().expect("condition").event_type = "NOT_A_TYPE".to_string();
        let templates = vec![event_template("a", "NODE_COMPLETED", 0), odd];
        assert!(subscribed_types(&templates).is_empty());
    }

    #[tokio::test]
    async fn typed_fan_in_delivers_only_subscribed_types() {
        let bus = Arc::new(EventBus::new(64));
        // Subscriptions are created inside `new`, so the forwarders already
        // see anything published afterwards.
        let mut fan_in = EventFanIn::new(&bus, &[EventType::NodeCompleted]);
        bus.publish(base_event(EventType::NodeFailed, "e1"))
            .unwrap();
        bus.publish(base_event(EventType::NodeCompleted, "e1"))
            .unwrap();
        let event = fan_in.recv().await.expect("typed channel event");
        assert_eq!(event.r#type.as_str(), "NODE_COMPLETED");
    }

    #[tokio::test]
    async fn add_types_subscribes_new_types_after_construction() {
        let bus = Arc::new(EventBus::new(64));
        let mut fan_in = EventFanIn::new(&bus, &[EventType::NodeCompleted]);
        // A template registered later declares a type the fan-in did not
        // have at construction; resync adds its channel.
        assert_eq!(fan_in.add_types(&[EventType::NodeFailed]), 1);
        assert_eq!(fan_in.add_types(&[EventType::NodeFailed]), 0);
        bus.publish(base_event(EventType::NodeFailed, "e1"))
            .unwrap();
        let event = fan_in.recv().await.expect("added type event");
        assert_eq!(event.r#type.as_str(), "NODE_FAILED");
    }

    #[tokio::test]
    async fn general_fan_in_delivers_every_type() {
        let bus = Arc::new(EventBus::new(64));
        let mut fan_in = EventFanIn::new(&bus, &[]);
        bus.publish(base_event(EventType::NodeCompleted, "e1"))
            .unwrap();
        bus.publish(base_event(EventType::NodeFailed, "e1"))
            .unwrap();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let event = fan_in.recv().await.expect("general channel event");
            seen.push(event.r#type.as_str().to_string());
        }
        seen.sort();
        assert_eq!(seen, vec!["NODE_COMPLETED", "NODE_FAILED"]);
    }
}
