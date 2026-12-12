use crate::coordinator::events::{publish_best_effort_failed, publish_cleanup_skipped};
use checkpoint_base::cleanup_policy::cleanup_strategies_from_retention;
use checkpoint_base::error::CheckpointError;
use checkpoint_base::strategy::CheckpointStrategy;
use checkpoint_file::event::CheckpointEventBus;
use checkpoint_file::file::FileCheckpointManager;
use checkpoint_state::state::CheckpointStateManager;
use std::collections::HashMap;
use wf_types::checkpoint::{
    BaseCheckpointCore, CheckpointContext, CheckpointTiming, CheckpointType, DeltaStorageConfig,
};
use wf_types::storage::CheckpointStorageMetadata;

/// Fixed manual privilege order shared by every manual entry: ephemeral
/// rejection first (interface layer), then the master switch (storage
/// policy layer), then the domain switch (domain policy layer). Manual
/// creation bypasses the trigger whitelist and cadence but never bypasses
/// these two switches. Each rejection carries its source so callers locate
/// the owning configuration without guessing. This gate is the single
/// source for manual decisions; engine integrations and API layers call it
/// instead of re-checking the ephemeral flag on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualReject {
    Ephemeral,
    MasterDisabled,
    DomainDisabled,
}

impl ManualReject {
    pub fn message(self) -> &'static str {
        match self {
            ManualReject::Ephemeral => "ephemeral read-only runs take no checkpoints; messages and execution records still persist, re-ask instead of resuming",
            ManualReject::MasterDisabled => {
                "manual checkpoint rejected: checkpointing is disabled (master switch)"
            }
            ManualReject::DomainDisabled => {
                "manual checkpoint rejected: checkpointing is disabled (domain switch)"
            }
        }
    }
}

/// Ordered manual gate: ephemeral, then master, then domain. Returns the
/// first rejection in that order so the same request reports identically
/// from every entry point.
pub fn check_manual_gate(
    ephemeral: bool,
    master_enabled: bool,
    domain_enabled: bool,
) -> Result<(), (ManualReject, &'static str)> {
    if ephemeral {
        return Err((ManualReject::Ephemeral, ManualReject::Ephemeral.message()));
    }
    if !master_enabled {
        return Err((
            ManualReject::MasterDisabled,
            ManualReject::MasterDisabled.message(),
        ));
    }
    if !domain_enabled {
        return Err((
            ManualReject::DomainDisabled,
            ManualReject::DomainDisabled.message(),
        ));
    }
    Ok(())
}

/// Master switch without consulting the trigger list. Hot paths must use
/// this (or `manual_allowed`) for enablement; the trigger whitelist belongs
/// to domain strategies and seed/test gating only.
pub fn storage_enabled(strategy: Option<&dyn CheckpointStrategy>) -> bool {
    strategy.map(|s| !s.is_disabled()).unwrap_or(true)
}

/// Shared storage-type decision: aggregate COUNT query semantics live in the
/// caller, this helper only maps count to Full/Delta.
pub fn decide_checkpoint_type_by_count(count: u64, config: &DeltaStorageConfig) -> CheckpointType {
    if !config.enabled {
        return CheckpointType::Full;
    }
    let effective_interval = config.baseline_interval.min(config.max_delta_chain_length);
    if count == 0 || effective_interval == 0 || count.is_multiple_of(effective_interval as u64) {
        CheckpointType::Full
    } else {
        CheckpointType::Delta
    }
}

/// Chain-length type decision shared by both coordinators. Full resets the
/// chain, Delta increments it, and reaching the baseline interval writes
/// Full again. The entity total stays out of this decision and serves only
/// the retention watermark, so aggressive cleanup never skews the type
/// sequence. Legacy rows without a chain position read as a fresh chain
/// head (Full), which is always restorable.
pub fn decide_checkpoint_type_by_chain(
    previous_position: Option<u32>,
    config: &DeltaStorageConfig,
) -> CheckpointType {
    if !config.enabled {
        return CheckpointType::Full;
    }
    let effective_interval = config.baseline_interval.min(config.max_delta_chain_length);
    if effective_interval == 0 {
        return CheckpointType::Full;
    }
    let Some(previous) = previous_position else {
        return CheckpointType::Full;
    };
    if (previous + 1).is_multiple_of(effective_interval) {
        CheckpointType::Full
    } else {
        CheckpointType::Delta
    }
}

/// Chain-length decision over already fetched latest metadata: the direct
/// input for `build` so type selection costs no extra query beyond the
/// predecessor read the assembly already performed.
pub fn decide_checkpoint_type_from_previous(
    previous: Option<&CheckpointStorageMetadata>,
    config: &DeltaStorageConfig,
) -> CheckpointType {
    decide_checkpoint_type_by_chain(previous.and_then(|p| p.chain_position), config)
}

/// Shared chain-position rule: Full resets to zero, Delta increments.
pub fn next_chain_position(
    checkpoint_type: &CheckpointType,
    previous_position: Option<u32>,
) -> u32 {
    match checkpoint_type {
        CheckpointType::Full => 0,
        CheckpointType::Delta => previous_position.map(|p| p + 1).unwrap_or(1),
    }
}

/// Build the checkpoint creation context shared by both coordinators. The
/// file checkpoint side effect has observable effects: the actor id is
/// resolved hierarchically, so calling this twice for one creation wastes work.
pub async fn prepare_context(
    file_checkpoint_manager: Option<&FileCheckpointManager>,
    entity_type: &str,
    entity_id: &str,
    trigger: CheckpointTiming,
    parent_execution_id: Option<&str>,
    ancestors: Option<&[String]>,
) -> Result<CheckpointContext, CheckpointError> {
    let actor_id = file_checkpoint_manager.map(|manager| match ancestors {
        Some(ancestors) => manager
            .resolve_actor_with_chain(entity_id, ancestors, parent_execution_id)
            .to_string(),
        None => manager
            .resolve_actor(entity_id, parent_execution_id)
            .to_string(),
    });
    Ok(CheckpointContext {
        entity_type: entity_type.to_string(),
        entity_id: entity_id.to_string(),
        trigger: Some(trigger),
        actor_id,
        attempt: None,
        retry_count: None,
        error: None,
        fallback_used: None,
        metadata: None,
    })
}

/// Assemble the wire custom fields: caller fields first, then the generated
/// chain-position and progress-coordinate fields, which win over a same-named
/// caller field so coordinates always describe the real execution state.
/// Both coordinators stamp the same wire shape.
pub fn stamp_custom_fields(
    caller: Option<HashMap<String, serde_json::Value>>,
    generated: HashMap<String, serde_json::Value>,
) -> HashMap<String, serde_json::Value> {
    let mut fields = caller.unwrap_or_default();
    for (key, value) in generated {
        fields.insert(key, value);
    }
    fields
}

/// Mark a seed creation context as explicitly non-restorable. Seed rows
/// stay creatable without a live entity but restore rejects them with an
/// explicit reason instead of failing later on missing loop config.
pub fn stamp_seed_marker(ctx: &mut CheckpointContext) {
    ctx.metadata.get_or_insert_default().insert(
        checkpoint_base::metadata::builder::SEED_INCOMPLETE_FIELD.to_string(),
        serde_json::json!(true),
    );
}

/// True when creation custom fields carry the seed marker, whether read
/// from stored metadata or from a not-yet-persisted context map.
pub fn is_seed_marked(custom_fields: &Option<HashMap<String, serde_json::Value>>) -> bool {
    checkpoint_base::metadata::builder::is_seed_incomplete(custom_fields)
}

/// Record the caller description in the creation context so row assembly
/// persists it under the caller description field. Both coordinators route
/// through this entry so the same parameter keeps the same stored meaning.
pub fn stamp_description(ctx: &mut CheckpointContext, description: Option<&str>) {
    if let Some(text) = description {
        ctx.metadata
            .get_or_insert_default()
            .insert("description".to_string(), serde_json::json!(text));
    }
}

/// Shared duplicate-gate comparison over stored metadata and freshly
/// computed coordinate fields. Both coordinators route their progress gate
/// through this entry so the equality semantics stay in one place while
/// each domain keeps its own key list and coordinate definition.
pub fn duplicate_gate_matched(
    stored: &Option<HashMap<String, serde_json::Value>>,
    current: &HashMap<String, serde_json::Value>,
    keys: &[&str],
) -> bool {
    checkpoint_base::metadata::builder::custom_fields_equal(stored, current, keys)
}

/// Read-modify-write description merge shared by the agent-loop and
/// workflow coordinators: rewrites the caller-supplied text under
/// `customFields.description` on the stored blob without allocating a new
/// row. The trigger label (`metadata.description`) and every other field are
/// untouched, and the blob timestamp is preserved so chain order never
/// shifts. When cleanup removed the target between the gate read and this
/// write, an explicit not-found error is reported so callers never mistake a
/// lost race for a successful merge.
pub async fn merge_description_back<M>(
    manager: &M,
    checkpoint_id: &str,
    entity_type: &str,
    entity_id: &str,
    description: &str,
    bus: Option<&CheckpointEventBus>,
) -> Result<CheckpointStorageMetadata, CheckpointError>
where
    M: CheckpointStateManager,
    M::Checkpoint: CheckpointBlob,
{
    let Some(mut checkpoint) = manager.load(checkpoint_id).await? else {
        publish_cleanup_skipped(
            bus,
            Some(checkpoint_id.to_string()),
            entity_id,
            "cleanup_skip",
            "merge target already cleaned up",
        );
        return Err(CheckpointError::NotFound {
            id: checkpoint_id.to_string(),
        });
    };
    let metadata = checkpoint.blob_metadata_mut().get_or_insert_default();
    match metadata
        .get_mut("customFields")
        .and_then(|v| v.as_object_mut())
    {
        Some(custom) => {
            custom.insert("description".to_string(), serde_json::json!(description));
        }
        None => {
            metadata.insert(
                "customFields".to_string(),
                serde_json::json!({ "description": description }),
            );
        }
    }
    manager.save(&checkpoint, entity_type, entity_id).await?;
    if let Some(meta) = manager.load_metadata(checkpoint_id).await? {
        return Ok(meta);
    }
    publish_cleanup_skipped(
        bus,
        Some(checkpoint_id.to_string()),
        entity_id,
        "cleanup_skip",
        "merged row cleaned up before re-read",
    );
    Err(CheckpointError::NotFound {
        id: checkpoint_id.to_string(),
    })
}

/// Shared duplicate-gate reuse: when progress coordinates compare equal the
/// caller reuses the latest row instead of persisting a duplicate. A changed
/// description merges back into the latest row; an unchanged or absent
/// description keeps the latest id. Merge failures are reported loudly so a
/// metadata write never silently blocks checkpointing.
pub async fn reuse_duplicate_checkpoint<M>(
    manager: &M,
    latest: &CheckpointStorageMetadata,
    entity_type: &str,
    entity_id: &str,
    description: Option<&str>,
    bus: Option<&CheckpointEventBus>,
) -> Result<String, CheckpointError>
where
    M: CheckpointStateManager,
    M::Checkpoint: CheckpointBlob,
{
    if let Some(text) = description {
        let current = latest
            .custom_fields
            .as_ref()
            .and_then(|fields| fields.get("description"))
            .and_then(|v| v.as_str());
        if current != Some(text) {
            let merged =
                merge_description_back(manager, &latest.id, entity_type, entity_id, text, bus)
                    .await?;
            return Ok(merged.id);
        }
    }
    Ok(latest.id.clone())
}

/// Blob surface both coordinators and the shared helpers need: the mutable
/// metadata map, the caller description stored under it, and the row id.
/// Both checkpoint types share the same core shape, so one blanket
/// implementation covers them.
pub trait CheckpointBlob: Send + Sync {
    /// Trigger description carried by the stored wire metadata, published
    /// with the persist event.
    fn blob_description(&self) -> Option<&str>;

    /// Mutable wire metadata map.
    fn blob_metadata_mut(&mut self) -> &mut Option<HashMap<String, serde_json::Value>>;
}

/// Direct checkpoint identity without serialization round-trips.
/// Coordinators implement this with field access; the serialization fallback
/// below is only for generic contexts.
pub trait CheckpointId: Send + Sync {
    fn checkpoint_id(&self) -> &str;
}

impl<TDelta, TSnapshot> CheckpointBlob for BaseCheckpointCore<TDelta, TSnapshot>
where
    TDelta: Send + Sync,
    TSnapshot: Send + Sync,
{
    fn blob_description(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|m| m.get("description"))
            .and_then(|v| v.as_str())
    }

    fn blob_metadata_mut(&mut self) -> &mut Option<HashMap<String, serde_json::Value>> {
        &mut self.metadata
    }
}

impl<TDelta, TSnapshot> CheckpointId for BaseCheckpointCore<TDelta, TSnapshot>
where
    TDelta: Send + Sync,
    TSnapshot: Send + Sync,
{
    fn checkpoint_id(&self) -> &str {
        &self.id
    }
}

pub trait CheckpointCoordinator: Send + Sync {
    type Checkpoint: Send + Sync + serde::Serialize + CheckpointId;
    type Entity: Send + Sync;
    type State: Send + Sync;

    /// Build the checkpoint context for an entity. This has side effects:
    /// it resolves the actor id, so calling it twice for one creation
    /// wastes work and must be avoided by reusing a single prepared context
    /// per creation.
    fn prepare(
        &self,
        entity_id: &str,
        trigger: CheckpointTiming,
    ) -> impl std::future::Future<Output = Result<CheckpointContext, CheckpointError>> + Send;

    fn build(
        &self,
        ctx: CheckpointContext,
        state: Self::State,
    ) -> impl std::future::Future<Output = Result<Self::Checkpoint, CheckpointError>> + Send;

    fn persist(
        &self,
        checkpoint: &Self::Checkpoint,
        entity_id: &str,
    ) -> impl std::future::Future<Output = Result<(), CheckpointError>> + Send;

    fn restore(
        &self,
        checkpoint_id: &str,
    ) -> impl std::future::Future<Output = Result<Self::Entity, CheckpointError>> + Send;

    fn delete(
        &self,
        checkpoint_id: &str,
    ) -> impl std::future::Future<Output = Result<bool, CheckpointError>> + Send;

    /// Structural validation of a checkpoint before it is persisted or
    /// restored:
    /// a FULL checkpoint must carry a snapshot, a DELTA checkpoint must carry
    /// `base_checkpoint_id` + `previous_checkpoint_id` + a delta.
    fn validate_checkpoint(
        &self,
        checkpoint: &Self::Checkpoint,
    ) -> impl std::future::Future<Output = Result<(), CheckpointError>> + Send;

    fn determine_type(
        &self,
        entity_id: &str,
        config: &DeltaStorageConfig,
    ) -> impl std::future::Future<
        Output = Result<wf_types::checkpoint::CheckpointType, CheckpointError>,
    > + Send;

    /// The strategy used by `create_checkpoint_with_strategy` to decide
    /// whether a checkpoint should be created for a trigger. `None` means
    /// every request is accepted.
    fn default_strategy(&self) -> Option<&dyn CheckpointStrategy>;

    /// Attached event bus for best-effort failure reporting. Best-effort
    /// branches (async projection, persistence queue, cleanup races) publish
    /// Failed events through it while staying non-fatal.
    fn event_bus(&self) -> Option<&CheckpointEventBus> {
        None
    }

    /// Shared post-persist pipeline entry: retention judgment followed by
    /// file projection, with sync/async as two forms. Coordinators implement
    /// this via `run_post_persist_pipeline`; engine integrations call the
    /// same entry through the inner coordinator instead of hand-rolling the
    /// order. Scope-aware callers pass their resolved scope, others pass
    /// `None` for the simplified form. Scope resolution failure must reject
    /// creation upstream, never degrade silently to the simplified form.
    fn post_persist(
        &self,
        checkpoint_id: &str,
        entity_id: &str,
        is_lifecycle: bool,
        scope: Option<&crate::ResolvedFileScope>,
    ) -> impl std::future::Future<Output = String> + Send {
        async move {
            let _ = scope;
            if self.async_persistence_enabled() {
                self.enqueue_persistence(checkpoint_id, entity_id).await;
                return "deferred".to_string();
            }
            match self.save_file_snapshot(checkpoint_id, entity_id).await {
                Ok(()) => "ok".to_string(),
                Err(err) => {
                    if is_lifecycle {
                        tracing::error!(
                            entity_id = %entity_id,
                            checkpoint_id = %checkpoint_id,
                            error = %err,
                            "file projection failed for lifecycle checkpoint (best-effort)"
                        );
                    } else {
                        tracing::warn!(
                            entity_id = %entity_id,
                            checkpoint_id = %checkpoint_id,
                            error = %err,
                            "file checkpoint creation failed (best-effort)"
                        );
                    }
                    crate::coordinator::events::publish_best_effort_failed(
                        self.event_bus(),
                        Some(checkpoint_id.to_string()),
                        entity_id,
                        "async_projection",
                        &format!("file projection failed: {err}"),
                    );
                    format!("failed: {err}")
                }
            }
        }
    }

    /// Best-effort file snapshot hook invoked by `create_checkpoint` after
    /// the checkpoint has been persisted. The default is a no-op; engine
    /// integrations (sqlite / file-history adapters) override it. Errors
    /// are logged with the state checkpoint id for correlation and never
    /// fail the create flow.
    fn save_file_snapshot(
        &self,
        checkpoint_id: &str,
        _entity_id: &str,
    ) -> impl std::future::Future<Output = Result<(), CheckpointError>> + Send {
        async move {
            let _ = checkpoint_id;
            Ok(())
        }
    }

    /// Whether post-persist side effects are deferred to a background
    /// persistence queue (`contentConfig.async`). When `true`,
    /// `create_checkpoint` enqueues the side effects via
    /// `enqueue_persistence` instead of running them inline, so the
    /// checkpoint id is returned before they complete. Default: `false`.
    fn async_persistence_enabled(&self) -> bool {
        false
    }

    /// Wait for all deferred persistence operations to complete. Call this
    /// before critical operations that require checkpoint durability
    /// (`waitForPersistence`). The default is a no-op.
    fn wait_for_persistence(&self) -> impl std::future::Future<Output = ()> + Send {
        async move {}
    }

    /// Defer post-persist side effects to the background persistence queue.
    /// The default runs them inline (equivalent to synchronous mode).
    fn enqueue_persistence(
        &self,
        checkpoint_id: &str,
        entity_id: &str,
    ) -> impl std::future::Future<Output = ()> + Send {
        async move {
            if let Err(err) = self.save_file_snapshot(checkpoint_id, entity_id).await {
                tracing::warn!(
                    entity_id = %entity_id,
                    checkpoint_id = %checkpoint_id,
                    error = %err,
                    "deferred file checkpoint creation failed (best-effort)"
                );
                crate::coordinator::events::publish_best_effort_failed(
                    self.event_bus(),
                    Some(checkpoint_id.to_string()),
                    entity_id,
                    "async_projection",
                    &format!("deferred file checkpoint creation failed: {err}"),
                );
            }
        }
    }

    /// Create, validate and persist a checkpoint for the trigger, returning
    /// the saved checkpoint id. This is the aggregate entry point:
    /// prepare -> build -> validate -> persist ->
    /// best-effort file snapshot.
    fn create_checkpoint(
        &self,
        trigger: CheckpointTiming,
        entity_id: &str,
        state: Self::State,
    ) -> impl std::future::Future<Output = Result<String, CheckpointError>> + Send {
        async move {
            let ctx = self.prepare(entity_id, trigger.clone()).await?;
            self.create_checkpoint_with_context(trigger, ctx, entity_id, state)
                .await
        }
    }

    /// Shared creation body over an already prepared context, so strategy
    /// gating and creation never prepare twice for one checkpoint.
    fn create_checkpoint_with_context(
        &self,
        trigger: CheckpointTiming,
        ctx: CheckpointContext,
        entity_id: &str,
        state: Self::State,
    ) -> impl std::future::Future<Output = Result<String, CheckpointError>> + Send {
        async move {
            let lifecycle = is_lifecycle_trigger(&trigger);
            let checkpoint = self.build(ctx, state).await?;
            self.validate_checkpoint(&checkpoint).await?;
            let checkpoint_id = checkpoint.checkpoint_id().to_string();
            self.persist(&checkpoint, entity_id).await?;
            let _ = self
                .post_persist(&checkpoint_id, entity_id, lifecycle, None)
                .await;
            Ok(checkpoint_id)
        }
    }

    /// Seed and test gating entry: consults the unified trigger whitelist.
    /// Hot paths never call this; domain strategies own trigger decisions
    /// in production and the unified copy keeps storage semantics only.
    /// The whitelist judgment here serves seed paths without a live entity
    /// and unit tests.
    fn create_checkpoint_with_strategy(
        &self,
        trigger: CheckpointTiming,
        entity_id: &str,
        state: Self::State,
    ) -> impl std::future::Future<Output = Result<Option<String>, CheckpointError>> + Send {
        async move {
            let ctx = self.prepare(entity_id, trigger.clone()).await?;
            if let Some(strategy) = self.default_strategy() {
                if !strategy.should_checkpoint(&trigger, &ctx) {
                    return Ok(None);
                }
            }
            self.create_checkpoint_with_context(trigger, ctx, entity_id, state)
                .await
                .map(Some)
        }
    }

    /// Whether a manual checkpoint is allowed. Manual creation honors the
    /// master switch only and bypasses the per-trigger whitelist and
    /// cadence, so it stays available even when the policy omits the manual
    /// trigger. No strategy means every manual request is accepted. Hot
    /// manual entries additionally honor the domain switch via
    /// `check_manual_gate`; this query reports the storage side only.
    fn manual_allowed(&self) -> bool {
        self.default_strategy()
            .map(|strategy| strategy.manual_allowed())
            .unwrap_or(true)
    }

    /// Storage master switch without consulting the trigger list. Hot
    /// manual entries order this before the domain switch via
    /// `check_manual_gate`.
    fn storage_master_enabled(&self) -> bool {
        storage_enabled(self.default_strategy())
    }

    /// Create a manual checkpoint: rejects only when the master switch is
    /// off, otherwise delegates to the unguarded aggregate entry point.
    /// Interface layers reject ephemeral runs first via `check_manual_gate`
    /// and domain integrations reject their own switch afterwards; this
    /// entry owns the master-switch step with a source-attributed reason.
    fn create_manual_checkpoint(
        &self,
        entity_id: &str,
        state: Self::State,
    ) -> impl std::future::Future<Output = Result<String, CheckpointError>> + Send {
        async move {
            if !self.manual_allowed() {
                return Err(CheckpointError::Strategy(
                    ManualReject::MasterDisabled.message().to_string(),
                ));
            }
            self.create_checkpoint(CheckpointTiming::Manual, entity_id, state)
                .await
        }
    }
}

/// Enforce the strategy's retention config after a successful persist.
///
/// `is_retention_exceeded` is the cheap gate (aggregate count plus the oldest
/// row, no full listing) and `cleanup_with_strategy` is the executor; the two
/// stay paired here so there is a single retention entry point. Best-effort:
/// every failure is warn-logged and never fails the persist that already
/// succeeded. `now` must come from the state manager's clock so gating and
/// execution read the same time source.
pub async fn enforce_retention<M>(
    manager: &M,
    strategy: &dyn CheckpointStrategy,
    entity_id: &str,
    now: Option<i64>,
) where
    M: CheckpointStateManager,
{
    let Some(retention) = strategy.retention_config() else {
        return;
    };
    let strategies = cleanup_strategies_from_retention(retention);
    if strategies.is_empty() {
        return;
    }
    let count = match manager.count_by_entity(entity_id).await {
        Ok(count) => count,
        Err(err) => {
            tracing::warn!(
                entity_id = %entity_id,
                error = %err,
                "retention cleanup skipped: checkpoint count unreadable"
            );
            return;
        }
    };
    let oldest_timestamp = match manager.list_by_entity_paged(entity_id, 0, 1).await {
        Ok(rows) => rows.first().map(|row| row.timestamp).unwrap_or(0),
        Err(err) => {
            tracing::warn!(
                entity_id = %entity_id,
                error = %err,
                "retention cleanup skipped: oldest checkpoint unreadable"
            );
            return;
        }
    };
    if !strategy.is_retention_exceeded(count as u32, oldest_timestamp, now) {
        return;
    }
    for cleanup in &strategies {
        if let Err(err) = manager.cleanup_with_strategy(entity_id, cleanup).await {
            tracing::warn!(
                entity_id = %entity_id,
                error = %err,
                "retention cleanup failed (best-effort)"
            );
        }
    }
}

/// Shared post-persist pipeline owned by the shared layer: retention
/// cleanup judgment followed by file projection. Sync and async are two
/// execution forms of this single pipeline, not two separate wirings. Both
/// coordinators and both engine integrations enter through here so the
/// order has exactly one definition. Returns the file status string carried
/// by creation events: `ok` on projected or empty history, `deferred` when
/// queued, `failed: ...` on projection failure. Async means the state row
/// is durable on return while the file association converges eventually;
/// callers needing strong consistency await `wait_for_persistence`.
#[allow(clippy::too_many_arguments)]
pub async fn run_post_persist_pipeline<M>(
    manager: &M,
    strategy: Option<&dyn CheckpointStrategy>,
    clock_now: Option<i64>,
    file_manager: Option<&FileCheckpointManager>,
    queue: &crate::coordinator::queue::PersistenceQueue,
    bus: Option<&CheckpointEventBus>,
    checkpoint_id: &str,
    entity_id: &str,
    async_persistence: bool,
    is_lifecycle: bool,
    scope: Option<&crate::ResolvedFileScope>,
) -> String
where
    M: CheckpointStateManager,
{
    if let Some(strategy) = strategy {
        enforce_retention(manager, strategy, entity_id, clock_now).await;
    }
    if async_persistence {
        crate::coordinator::projection::enqueue_persistence_scoped(
            queue,
            file_manager,
            bus,
            checkpoint_id,
            entity_id,
            scope,
        )
        .await;
        return "deferred".to_string();
    }
    match crate::coordinator::projection::save_file_snapshot_scoped(
        file_manager,
        checkpoint_id,
        entity_id,
        scope,
    )
    .await
    {
        Ok(()) => "ok".to_string(),
        Err(err) => {
            if is_lifecycle {
                tracing::error!(
                    entity_id = %entity_id,
                    checkpoint_id = %checkpoint_id,
                    error = %err,
                    "file projection failed for lifecycle checkpoint (best-effort)"
                );
            } else {
                tracing::warn!(
                    entity_id = %entity_id,
                    checkpoint_id = %checkpoint_id,
                    error = %err,
                    "file checkpoint creation failed (best-effort)"
                );
            }
            publish_best_effort_failed(
                bus,
                Some(checkpoint_id.to_string()),
                entity_id,
                "async_projection",
                &format!("file projection failed: {err}"),
            );
            format!("failed: {err}")
        }
    }
}

/// Latest-metadata read for the duplicate gate with explicit failure
/// reporting. Hit and miss stay silent; a storage read failure publishes a
/// `Failed` event (`dedup_gate_read`) and resolves to `None` so creation
/// proceeds fail-open. The three states stay distinguishable on the event
/// channel: hit reuses without a new row, miss creates a row, read failure
/// creates a row plus the failure event.
pub async fn gate_latest_or_report<M>(
    manager: &M,
    entity_id: &str,
    bus: Option<&CheckpointEventBus>,
) -> Option<CheckpointStorageMetadata>
where
    M: CheckpointStateManager,
{
    match manager.get_latest(entity_id).await {
        Ok(latest) => latest,
        Err(err) => {
            tracing::warn!(
                entity_id = %entity_id,
                error = %err,
                "duplicate gate unreadable; proceeding fail-open"
            );
            publish_best_effort_failed(
                bus,
                None,
                entity_id,
                "dedup_gate_read",
                &format!("duplicate gate metadata read failed: {err}"),
            );
            None
        }
    }
}

/// Index-only base walk shared by both coordinators: follows predecessor
/// links through metadata reads only and returns the nearest Full row id.
/// Snapshot bodies are never loaded here; the caller loads the base body
/// once for the diff. A missing predecessor link resolves to `None` so the
/// caller falls back to Full instead of writing a Delta over a broken link.
pub async fn find_base_id_via_metadata<M>(
    manager: &M,
    previous: &Option<CheckpointStorageMetadata>,
) -> Result<Option<String>, CheckpointError>
where
    M: CheckpointStateManager,
{
    use wf_types::checkpoint::CheckpointType;
    let mut cursor: Option<String> = previous.as_ref().map(|p| p.id.clone());
    let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
    while let Some(id) = cursor {
        if !visited.insert(id.clone()) {
            break;
        }
        let Some(meta) = manager.load_metadata(&id).await? else {
            break;
        };
        if meta.checkpoint_type == CheckpointType::Full {
            return Ok(Some(id));
        }
        cursor = meta.previous_checkpoint_id.clone();
    }
    Ok(None)
}

/// Expected-predecessor check for optimistic concurrency: `None` expected
/// means the chain was empty at assembly time. Returns the current latest
/// on mismatch so the caller can retry once or reuse it directly.
pub async fn check_predecessor_unchanged<M>(
    manager: &M,
    entity_id: &str,
    expected_id: Option<&str>,
) -> Result<(), Box<Option<CheckpointStorageMetadata>>>
where
    M: CheckpointStateManager,
{
    let current = manager
        .get_latest(entity_id)
        .await
        .map_err(|_| Box::new(None))?;
    let current_id = current.as_ref().map(|m| m.id.as_str());
    if current_id == expected_id {
        Ok(())
    } else {
        Err(Box::new(current))
    }
}

/// Whether the trigger marks an execution lifecycle boundary. Lifecycle
/// checkpoints honor the master switch but bypass per-trigger cadence, so
/// both coordinators classify the same trigger set identically.
pub fn is_lifecycle_trigger(trigger: &CheckpointTiming) -> bool {
    matches!(
        trigger,
        CheckpointTiming::Manual
            | CheckpointTiming::OnComplete
            | CheckpointTiming::OnPause
            | CheckpointTiming::OnCancel
            | CheckpointTiming::OnTimeout
            | CheckpointTiming::OnStopped
            | CheckpointTiming::OnFailure
    )
}

/// Shared synchronous metadata index over pre-built checkpoint metadata
/// for child discovery breadth-first traversal, which runs synchronously.
pub struct ChildDiscoveryIndex {
    index: HashMap<String, CheckpointStorageMetadata>,
}

impl ChildDiscoveryIndex {
    pub fn new(index: HashMap<String, CheckpointStorageMetadata>) -> Self {
        Self { index }
    }
}

impl checkpoint_state::restore::ChildDiscoveryLoader for ChildDiscoveryIndex {
    fn load_child_metadata(
        &self,
        id: &str,
    ) -> Result<Option<CheckpointStorageMetadata>, CheckpointError> {
        Ok(self.index.get(id).cloned())
    }
}

pub type ChildMetadataIndex = ChildDiscoveryIndex;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinator::agent::AgentCheckpointCoordinator;
    use checkpoint_state::state::AgentCheckpointStateManager;
    use wf_storage::backend::StorageBackend;
    use wf_types::checkpoint::agent::AgentStateSnapshot;
    use wf_types::checkpoint::CheckpointTiming;

    fn make_snapshot() -> AgentStateSnapshot {
        AgentStateSnapshot {
            authorization: None,
            agent_loop_id: "loop-1".to_string(),
            status: "running".to_string(),
            current_iteration: 1,
            tool_call_count: 0,
            conversation_snapshot: None,
            conversation_view: None,
            message_seq_start: None,
            message_seq_end: None,
            message_next_seq: None,
            conversation_ledger: None,
            conversation_tracker: None,
            conversation_compaction: None,
            conversation_anchors: None,
            tool_call_history: None,
            is_streaming: None,
            variable_snapshots: None,
            error: None,
            started_at: None,
            completed_at: None,
            error_records: None,
            retry_totals: None,
            interruption_records: None,
            event_records: None,
            iteration_history: None,
            current_iteration_record: None,
            stream_message: None,
            pending_tool_call_ids: None,
            trigger_state: None,
            hierarchy: None,
            messages: None,
            tool_discovery_state: None,
            permanently_failed_tools: None,
            loop_config: None,
        }
    }

    async fn persist_one() -> AgentCheckpointCoordinator {
        let storage = std::sync::Arc::new(StorageBackend::new_memory());
        let sm = AgentCheckpointStateManager::new(storage);
        let coord = AgentCheckpointCoordinator::new(sm);
        let ctx = coord
            .prepare("loop-1", CheckpointTiming::AfterExecute)
            .await
            .unwrap();
        let cp = coord.build(ctx, make_snapshot()).await.unwrap();
        coord.persist(&cp, "loop-1").await.unwrap();
        coord
    }

    #[tokio::test]
    async fn reuse_duplicate_keeps_latest_id_without_description_change() {
        let coord = persist_one().await;
        let sm = coord.state_manager();
        let latest = sm.get_latest("loop-1").await.unwrap().unwrap();

        // No description on the caller side: the latest id is reused.
        let id = reuse_duplicate_checkpoint(sm, &latest, "agent_loop", "loop-1", None, None)
            .await
            .unwrap();
        assert_eq!(id, latest.id.to_string());

        // A description equal to the current one: reused without a merge.
        reuse_duplicate_checkpoint(sm, &latest, "agent_loop", "loop-1", Some("d1"), None)
            .await
            .unwrap();
        let latest2 = sm.get_latest("loop-1").await.unwrap().unwrap();
        let id = reuse_duplicate_checkpoint(sm, &latest2, "agent_loop", "loop-1", Some("d1"), None)
            .await
            .unwrap();
        assert_eq!(id, latest2.id.to_string());
        // Exactly one row still exists: duplicates were never persisted.
        assert_eq!(sm.count_by_entity("loop-1").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn reuse_duplicate_merges_changed_description_back_into_latest_row() {
        let coord = persist_one().await;
        let sm = coord.state_manager();
        let latest = sm.get_latest("loop-1").await.unwrap().unwrap();

        let id =
            reuse_duplicate_checkpoint(sm, &latest, "agent_loop", "loop-1", Some("changed"), None)
                .await
                .unwrap();
        assert_eq!(id, latest.id.to_string());

        // The merge lands on the blob metadata's `customFields.description`
        // (the caller-facing description); the trigger label on the blob
        // stays untouched.
        let blob = sm.load(&latest.id).await.unwrap().unwrap();
        let custom = blob
            .metadata
            .as_ref()
            .and_then(|m| m.get("customFields"))
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str());
        assert_eq!(custom, Some("changed"));
    }

    #[tokio::test]
    async fn merge_description_back_fails_when_target_was_cleaned() {
        let coord = persist_one().await;
        let sm = coord.state_manager();
        let latest = sm.get_latest("loop-1").await.unwrap().unwrap();
        sm.delete(&latest.id).await.unwrap();

        let bus = checkpoint_file::event::CheckpointEventBus::new();
        let mut rx = bus.subscribe();
        let err =
            merge_description_back(sm, &latest.id, "agent_loop", "loop-1", "late", Some(&bus))
                .await
                .unwrap_err();
        assert!(matches!(err, CheckpointError::NotFound { .. }));
        let event = rx.recv().await.expect("skip event");
        assert!(matches!(
            event,
            checkpoint_file::event::CheckpointEvent::Skipped { .. }
        ));
    }
}
