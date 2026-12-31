//! Cron scheduler producer for trigger templates.
//!
//! The scheduler owns time: it ticks `ScheduleSpec` templates registered in
//! the resource registries and publishes `NODE_CUSTOM_EVENT`s the listener
//! matches through `TriggerSource::translate_schedule_to_condition`. The
//! scheduler shares the listener shutdown token, so it lives and dies with
//! the trigger subsystem (`assemble_trigger_subsystem`).
//!
//! Execution routing: schedule producers are creation-only. Registration
//! rejects execution-scoped schedules because no definition surface binds a
//! schedule name to a live execution yet (a static execution id in a
//! template would be stale the moment the execution ends, and registration
//! time never knows runtime ids), so every tick this scheduler publishes
//! is execution-less; only execution-creating actions
//! (`TriggerAction::is_execution_creating`) match those, and the `fire_id`
//! metadata keys their idempotency and quota. Execution-scoped timing
//! needs a schedule-ownership surface on definitions first; until then
//! scoped webhooks (whose body names the execution) are the scoped
//! producer path.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::DateTime;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use wf_core::registry::Registry;
use wf_core::EventBus;
use wf_resource::registry::ResourceRegistries;
use wf_types::events::{BaseEvent, EventType};
use wf_types::trigger::{
    CronSchedule, ScheduleMisfirePolicy, ScheduleSpec, TriggerProducer, TriggerTarget,
    FIRE_ID_METADATA_KEY, PRODUCER_SOURCE_METADATA_KEY, TRIGGER_INPUT_METADATA_KEY,
};

/// How often the scheduler re-reads templates even when no tick is near
/// (picks up newly registered schedules without a restart).
const TEMPLATE_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// Upper bound on catch-up fires for one template under `FireAll`.
const MAX_CATCH_UP_FIRES: u32 = 10;

/// Per-schedule fire cursor (`last_fire` unix seconds). Production
/// assembly injects the durable storage-backed implementation so cursors
/// survive restarts and the misfire policy applies to ticks missed while
/// the process was down. The memory implementation serves the no-storage
/// fallback (with a startup warning) and tests. Cross-instance double
/// firing stays possible because read-fire-write is not atomic; a
/// repeated tick still shares one `fire_id` (`<name>:<tick>`), so the
/// governor budget and ledger idempotency keys dedupe it downstream.
#[async_trait]
pub trait ScheduleStateStore: Send + Sync {
    async fn last_fire(&self, schedule_name: &str) -> Option<i64>;
    async fn set_last_fire(&self, schedule_name: &str, timestamp: i64);
}

/// Process-local schedule cursors.
#[derive(Debug, Default)]
pub struct MemoryScheduleStateStore {
    cursors: tokio::sync::Mutex<HashMap<String, i64>>,
}

impl MemoryScheduleStateStore {
    pub fn new() -> Self {
        Self {
            cursors: tokio::sync::Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl ScheduleStateStore for MemoryScheduleStateStore {
    async fn last_fire(&self, schedule_name: &str) -> Option<i64> {
        self.cursors.lock().await.get(schedule_name).copied()
    }

    async fn set_last_fire(&self, schedule_name: &str, timestamp: i64) {
        self.cursors
            .lock()
            .await
            .insert(schedule_name.to_string(), timestamp);
    }
}

/// Key-value cursor persistence behind [`StorageScheduleStateStore`],
/// implemented for every schedule-cursor storage adapter (the same
/// blanket-adapter pattern the trigger ledger recorder uses).
#[async_trait]
pub trait ScheduleCursorStore: Send + Sync {
    async fn load_cursor(&self, schedule_name: &str) -> Option<i64>;
    async fn save_cursor(&self, schedule_name: &str, timestamp: i64);
}

#[async_trait]
impl<S> ScheduleCursorStore for S
where
    S: wf_storage::adapter::schedule_cursor::ScheduleCursorStorageAdapter,
{
    async fn load_cursor(&self, schedule_name: &str) -> Option<i64> {
        match self.load(schedule_name).await {
            Ok(Some(cursor)) => Some(cursor.last_fire),
            Ok(None) => None,
            Err(error) => {
                warn!(
                    schedule = schedule_name,
                    error = %error,
                    "schedule cursor load failed; treating the schedule as unseen"
                );
                None
            }
        }
    }

    async fn save_cursor(&self, schedule_name: &str, timestamp: i64) {
        let cursor = wf_types::ScheduleCursorStorageMetadata {
            id: wf_types::Id::from(schedule_name.to_string()),
            schedule_name: schedule_name.to_string(),
            last_fire: timestamp,
            updated_at: wf_common::now(),
        };
        if let Err(error) = self.save(&cursor).await {
            warn!(
                schedule = schedule_name,
                error = %error,
                "schedule cursor save failed; ticks may re-fire after restart"
            );
        }
    }
}

/// Durable [`ScheduleStateStore`] backed by the schedule-cursor storage
/// adapter. Cursor storage failures degrade to first-sighting behavior
/// with a warning instead of blocking the scheduler loop.
pub struct StorageScheduleStateStore {
    store: Arc<dyn ScheduleCursorStore>,
}

impl StorageScheduleStateStore {
    pub fn new(store: Arc<dyn ScheduleCursorStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl ScheduleStateStore for StorageScheduleStateStore {
    async fn last_fire(&self, schedule_name: &str) -> Option<i64> {
        self.store.load_cursor(schedule_name).await
    }

    async fn set_last_fire(&self, schedule_name: &str, timestamp: i64) {
        self.store.save_cursor(schedule_name, timestamp).await;
    }
}

/// Dependencies of the scheduler background task.
pub struct SchedulerDeps {
    pub event_bus: Arc<EventBus>,
    pub registries: Arc<ResourceRegistries>,
    pub state_store: Arc<dyn ScheduleStateStore>,
    pub shutdown: CancellationToken,
}

struct ScheduleEntry {
    name: String,
    /// Stored definition identity of the scheduled template, when it
    /// was built from one, so ticks can report which template version
    /// fired.
    source_id: Option<wf_types::Id>,
    source_version: Option<String>,
    spec: ScheduleSpec,
    parsed: CronSchedule,
}

/// Snapshot every enabled schedule template with a valid spec.
fn snapshot_schedules(registries: &Arc<ResourceRegistries>) -> Vec<ScheduleEntry> {
    let mut entries = Vec::new();
    for key in registries.trigger_templates().list() {
        let Some(template) = registries.trigger_templates().get(&key) else {
            continue;
        };
        if !template.enabled.unwrap_or(true) {
            continue;
        }
        let Some(TriggerProducer::Schedule(spec)) = &template.producer else {
            continue;
        };
        let spec = spec.clone();
        // Defense in depth: registration rejects execution-scoped
        // schedules, but a template registered around validation must
        // never tick silently for a live execution it cannot name.
        if matches!(spec.target, TriggerTarget::ExecutionScoped) {
            warn!(
                "Schedule '{}' is execution-scoped, skipping (no binding surface exists yet; use a Create target)",
                template.name
            );
            continue;
        }
        if !spec.enabled {
            continue;
        }
        match spec.validate(&template.name) {
            Ok(parsed) => entries.push(ScheduleEntry {
                name: template.name.clone(),
                source_id: template.source_id.clone(),
                source_version: template.source_version.clone(),
                spec,
                parsed,
            }),
            Err(e) => warn!(
                "Schedule '{}' failed validation at tick time: {}",
                template.name, e
            ),
        }
    }
    entries
}

/// Publish one tick as a `NODE_CUSTOM_EVENT`. Creation ticks carry no
/// `execution_id` and stamp `fire_id` plus the target input for the
/// creation runners.
fn publish_tick(bus: &Arc<EventBus>, entry: &ScheduleEntry, fire_at: i64) {
    let fire_id = format!("{}:{}", entry.name, fire_at);
    let mut metadata: HashMap<String, serde_json::Value> = HashMap::from([
        (
            PRODUCER_SOURCE_METADATA_KEY.to_string(),
            serde_json::json!("schedule"),
        ),
        ("fired_at".to_string(), serde_json::json!(fire_at)),
        ("cron".to_string(), serde_json::json!(entry.spec.cron)),
        (FIRE_ID_METADATA_KEY.to_string(), serde_json::json!(fire_id)),
    ]);
    // Identity accounting only: scheduler templates are never pinned
    // (nothing declares a pin on their behalf), but every tick reports
    // which live template version fired.
    if let Some(source_id) = &entry.source_id {
        metadata.insert(
            "template_id".to_string(),
            serde_json::json!(source_id.to_string()),
        );
    }
    if let Some(source_version) = &entry.source_version {
        metadata.insert(
            "template_version".to_string(),
            serde_json::json!(source_version),
        );
    }
    if let TriggerTarget::Create {
        input: Some(input), ..
    } = &entry.spec.target
    {
        metadata.insert(TRIGGER_INPUT_METADATA_KEY.to_string(), input.clone());
    }
    let event = BaseEvent {
        id: wf_common::generate_id(),
        r#type: EventType::NodeCustomEvent,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some(entry.name.clone()),
        metadata: Some(metadata),
    };
    if let Err(e) = bus.publish(event) {
        warn!("Scheduler failed to publish tick '{}': {}", entry.name, e);
    } else {
        debug!("Scheduler fired '{}' ({})", entry.name, fire_id);
    }
}

/// Fire every due tick of one schedule entry, applying the misfire policy.
/// Returns the cursor to persist.
async fn fire_due_entry(
    deps: &SchedulerDeps,
    entry: &ScheduleEntry,
    now: i64,
    last: Option<i64>,
) -> i64 {
    let after = |ts: i64| {
        DateTime::from_timestamp(ts, 0)
            .unwrap_or_else(|| DateTime::from_timestamp(0, 0).expect("epoch"))
            .to_utc()
    };
    let Some(last) = last else {
        // First sighting: no catch-up, the cursor starts now.
        return now;
    };
    // Collect dues since the cursor.
    let mut dues = Vec::new();
    let mut cursor = last;
    while dues.len() < MAX_CATCH_UP_FIRES as usize {
        let next = match entry
            .parsed
            .next_after(after(cursor), entry.spec.tz.as_deref())
        {
            Ok(next) => next.timestamp(),
            Err(e) => {
                warn!(
                    "Schedule '{}' cannot compute the next fire: {}",
                    entry.name, e
                );
                return now;
            }
        };
        if next > now {
            break;
        }
        dues.push(next);
        cursor = next;
    }
    if dues.is_empty() {
        return last;
    }
    let fire = |fire_at: i64| {
        publish_tick(&deps.event_bus, entry, fire_at);
    };
    match entry.spec.misfire {
        ScheduleMisfirePolicy::Skip => {
            if dues.len() == 1 {
                fire(dues[0]);
            } else {
                debug!(
                    "Schedule '{}' skipped {} missed tick(s)",
                    entry.name,
                    dues.len()
                );
            }
            now
        }
        ScheduleMisfirePolicy::FireOnce => {
            fire(*dues.last().expect("non-empty"));
            now
        }
        ScheduleMisfirePolicy::FireAll => {
            for due in &dues {
                fire(*due);
            }
            now
        }
    }
}

/// Run the scheduler loop until shutdown.
pub async fn run_scheduler(deps: SchedulerDeps) {
    loop {
        let entries = snapshot_schedules(&deps.registries);
        let now_ms = wf_common::now();
        let now = now_ms / 1000;
        // Fire dues first (catch-up from before this loop started).
        for entry in &entries {
            let last = deps.state_store.last_fire(&entry.name).await;
            let cursor = fire_due_entry(&deps, entry, now, last).await;
            deps.state_store.set_last_fire(&entry.name, cursor).await;
        }
        // Sleep until the nearest next fire (or the refresh interval).
        let mut sleep_for = TEMPLATE_REFRESH_INTERVAL;
        for entry in &entries {
            let anchor = deps.state_store.last_fire(&entry.name).await.unwrap_or(now);
            let anchor = DateTime::from_timestamp(anchor, 0)
                .unwrap_or_else(|| DateTime::from_timestamp(0, 0).expect("epoch").to_utc())
                .to_utc();
            if let Ok(next) = entry.parsed.next_after(anchor, entry.spec.tz.as_deref()) {
                let delta = next.timestamp() - now;
                if delta > 0 {
                    sleep_for = sleep_for.min(Duration::from_secs(delta as u64));
                } else {
                    sleep_for = Duration::from_secs(1);
                    break;
                }
            }
        }
        tokio::select! {
            _ = deps.shutdown.cancelled() => {
                debug!("Scheduler shutdown requested");
                break;
            }
            _ = tokio::time::sleep(sleep_for) => {}
        }
    }
}

/// Spawn the scheduler background task sharing the listener shutdown token.
pub fn spawn_scheduler(deps: SchedulerDeps) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { run_scheduler(deps).await })
}
