//! Trigger template registry.

use serde::Serialize;

use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::trigger_template::TriggerTemplateListOptions;
use wf_types::trigger::TriggerTemplate;
use wf_types::TriggerTemplateStorageMetadata;

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiResult};

/// Trigger template filter.
#[derive(Debug, Clone, Default)]
pub struct AgentTriggerTemplateFilter {
    pub classification: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub name: Option<String>,
}

/// Digest of a trigger template.
#[derive(Debug, Clone, Serialize)]
pub struct AgentTriggerTemplateSummary {
    pub id: String,
    pub name: String,
    /// Derived from producer + condition shape (see
    /// `TriggerTemplateStorageMetadata::classification`); never stored.
    pub classification: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    pub enabled: bool,
    pub updated_at: i64,
}

/// Query trigger templates with an optional filter.
pub async fn query(
    ctx: &ApiContext,
    filter: Option<&AgentTriggerTemplateFilter>,
) -> ApiResult<Vec<TriggerTemplateStorageMetadata>> {
    let options = filter.map(|f| TriggerTemplateListOptions {
        offset: None,
        limit: None,
        classification_filter: f.classification.clone(),
        name_filter: f.name.clone(),
        category_filter: f.category.clone(),
        enabled_filter: f.enabled,
    });
    let mut templates = ctx.storage.trigger_template.list(options).await?;
    if let Some(filter) = filter {
        if let Some(tags) = &filter.tags {
            templates.retain(|t| {
                tags.is_empty()
                    || t.tags
                        .as_ref()
                        .map(|existing| tags.iter().any(|tag| existing.contains(tag)))
                        .unwrap_or(false)
            });
        }
    }
    Ok(templates)
}

pub async fn query_by_classification(
    ctx: &ApiContext,
    classification: &str,
) -> ApiResult<Vec<TriggerTemplateStorageMetadata>> {
    query(
        ctx,
        Some(&AgentTriggerTemplateFilter {
            classification: Some(classification.to_string()),
            ..AgentTriggerTemplateFilter::default()
        }),
    )
    .await
}

pub async fn query_by_category(
    ctx: &ApiContext,
    category: &str,
) -> ApiResult<Vec<TriggerTemplateStorageMetadata>> {
    query(
        ctx,
        Some(&AgentTriggerTemplateFilter {
            category: Some(category.to_string()),
            ..AgentTriggerTemplateFilter::default()
        }),
    )
    .await
}

pub async fn query_by_tags(
    ctx: &ApiContext,
    tags: &[String],
) -> ApiResult<Vec<TriggerTemplateStorageMetadata>> {
    query(
        ctx,
        Some(&AgentTriggerTemplateFilter {
            tags: Some(tags.to_vec()),
            ..AgentTriggerTemplateFilter::default()
        }),
    )
    .await
}

/// Template summaries, optionally filtered.
pub async fn summaries(
    ctx: &ApiContext,
    filter: Option<&AgentTriggerTemplateFilter>,
) -> ApiResult<Vec<AgentTriggerTemplateSummary>> {
    Ok(query(ctx, filter)
        .await?
        .into_iter()
        .map(|t| AgentTriggerTemplateSummary {
            id: t.id.to_string(),
            classification: t.classification().to_string(),
            name: t.name.clone(),
            description: t.description,
            category: t.category,
            tags: t.tags,
            enabled: t.enabled,
            updated_at: t.updated_at,
        })
        .collect())
}

/// Keyword search over template names / descriptions.
pub async fn search(
    ctx: &ApiContext,
    keyword: &str,
) -> ApiResult<Vec<TriggerTemplateStorageMetadata>> {
    let keyword = keyword.trim().to_lowercase();
    let all = ctx.storage.trigger_template.list(None).await?;
    Ok(all
        .into_iter()
        .filter(|t| {
            t.name.to_lowercase().contains(&keyword)
                || t.description
                    .as_deref()
                    .map(|d| d.to_lowercase().contains(&keyword))
                    .unwrap_or(false)
        })
        .collect())
}

/// Convert stored metadata into the typed trigger template the validators
/// and the registry consume. Single conversion shared by save and dry-run
/// so both check the same document.
pub fn to_typed(template: &TriggerTemplateStorageMetadata) -> TriggerTemplate {
    // Producer-driven templates derive their condition from the producer
    // spec at conversion time, so the stored condition can never drift
    // from the spec the scheduler / gateway actually read.
    let condition = match &template.producer {
        Some(producer) => Some(producer.condition(&template.name)),
        None => template
            .condition
            .as_ref()
            .and_then(|value| serde_json::from_value(value.clone()).ok()),
    };
    TriggerTemplate {
        producer: template.producer.clone(),
        name: template.name.clone(),
        source_id: Some(template.id.clone()),
        source_version: template.version.clone(),
        description: template.description.clone(),
        condition,
        action: template
            .action_config
            .as_ref()
            .and_then(|value| serde_json::from_value(value.clone()).ok()),
        enabled: Some(template.enabled),
        max_triggers: template.max_triggers,
        priority: template.priority,
        dispatch_mode: template.dispatch_mode,
        created_at: template.created_at,
        updated_at: template.updated_at,
    }
}

/// Read-only dry-run validation of a trigger template: full shape plus
/// action reference closure plus competition scopes, without persisting
/// anything or touching the registry.
///
/// The compile gate calls this before save; the formal save re-runs the
/// same checks as its final gate.
pub async fn validate_dry_run(
    ctx: &ApiContext,
    template: &TriggerTemplateStorageMetadata,
) -> ApiResult<wf_types::ValidationResult> {
    let typed = to_typed(template);
    let val_ctx = crate::workflow::validation::build_reference_context(ctx).await;
    let validator = crate::trigger::validation::TriggerValidator::new(&val_ctx);
    Ok(validator.validate(&typed))
}

/// The formal-save entry gate for a trigger template, shared by the
/// formal save and by manual version snapshots: required fields, a
/// strict business version when present, and the competition scopes of
/// the merged registry set. The full reference-closure validator runs
/// read-only in the dry-run endpoint and as the promotion gate, so
/// incomplete templates remain storable while promotion stays strict.
pub(crate) async fn validate_formal_save(
    ctx: &ApiContext,
    template: &TriggerTemplateStorageMetadata,
) -> ApiResult<()> {
    if template.name.trim().is_empty() {
        return Err(crate::infra::error::ApiError::Validation(
            "name: required".to_string(),
        ));
    }
    wf_types::validate_business_version(template.version.as_deref())
        .map_err(crate::infra::error::ApiError::Validation)?;
    let incoming = to_typed(template);
    {
        use wf_core::registry::Registry;
        let existing: Vec<TriggerTemplate> = ctx
            .registries
            .trigger_templates()
            .list()
            .iter()
            .filter_map(|key| {
                ctx.registries
                    .trigger_templates()
                    .get(key)
                    .map(|t| t.as_ref().clone())
            })
            .collect();
        let reports = wf_config::processor::trigger::check_trigger_scopes(
            &existing,
            std::slice::from_ref(&incoming),
        );
        for report in &reports {
            if report.incoming_names.is_empty() {
                tracing::warn!(
                    "pre-existing trigger scope violation without incoming subscriber: {}",
                    report.message,
                );
                continue;
            }
            if report.incoming_names.iter().any(|n| n == &incoming.name) {
                return Err(crate::infra::error::ApiError::Validation(
                    report.message.clone(),
                ));
            }
        }
    }
    Ok(())
}

/// Register or overwrite a trigger template.
///
/// The competition scopes of the merged registry set are checked before
/// anything is persisted: a scope violation rejects the save without
/// touching storage or the registry.
pub async fn save(
    ctx: &ApiContext,
    template: &TriggerTemplateStorageMetadata,
) -> ApiResult<crate::infra::dependency::UpdateImpactReport> {
    validate_formal_save(ctx, template).await?;
    let mut template = template.clone();
    // Persist the producer-derived condition alongside the spec so the
    // stored row reads the same way `to_typed` rebuilds it.
    if let Some(producer) = &template.producer {
        template.condition = serde_json::to_value(producer.condition(&template.name)).ok();
    }
    // The revision continues from the stored row, never from the incoming
    // document: a snapshot or clone payload carries a stale revision
    // that must not leak into the formal row.
    template.revision = ctx
        .storage
        .trigger_template
        .load(&template.id)
        .await?
        .map(|row| row.revision + 1)
        .unwrap_or(1);
    template.updated_at = wf_common::monotonic_now();
    ctx.storage.trigger_template.save(&template).await?;
    ctx.registries.upsert_trigger_template(to_typed(&template));
    crate::infra::dependency::apply_write_impact(
        ctx,
        crate::definition::draft::DefinitionKind::Trigger,
        &template.id.to_string(),
        "saved",
    )
    .await
}

/// Replace the stored trigger template from the transport surface.
///
/// The caller echoes back the `revision` it read; a mismatch is a
/// conflict instead of a silent overwrite. A content-changing replace
/// first preserves the stored template as a snapshot. Internal trusted
/// callers keep using [`save`] directly.
pub async fn replace(
    ctx: &ApiContext,
    template: &TriggerTemplateStorageMetadata,
) -> ApiResult<crate::infra::dependency::UpdateImpactReport> {
    match get(ctx, &template.id.to_string()).await {
        Ok(stored) => {
            if stored.revision != template.revision {
                return Err(crate::infra::error::ApiError::Conflict(format!(
                    "trigger template '{}' was modified since it was read (expected revision {}, got {}); reload before saving",
                    template.id, stored.revision, template.revision
                )));
            }
            let mut before = stored.clone();
            before.updated_at = 0;
            before.revision = 0;
            let mut after = template.clone();
            after.updated_at = 0;
            after.revision = 0;
            if before != after {
                validate_formal_save(ctx, template).await?;
                crate::definition::draft::preserve_formal_snapshot(
                    ctx,
                    crate::definition::draft::DefinitionKind::Trigger,
                    &template.id.to_string(),
                    "pre-update",
                )
                .await?;
            }
        }
        Err(crate::infra::error::ApiError::NotFound { .. }) => {}
        Err(other) => return Err(other),
    }
    save(ctx, template).await
}

pub async fn get(ctx: &ApiContext, id: &str) -> ApiResult<TriggerTemplateStorageMetadata> {
    ctx.storage
        .trigger_template
        .load(id)
        .await?
        .ok_or_else(|| not_found("trigger_template", id))
}

pub async fn delete(ctx: &ApiContext, id: &str) -> ApiResult<bool> {
    let deleted = crate::infra::reference::delete_with_reference_check(
        ctx,
        crate::infra::reference::ReferenceKind::Trigger,
        id,
        false,
    )
    .await?;
    if deleted {
        use wf_storage::adapter::base::BaseStorageAdapter;
        let _ = ctx.storage.trigger_draft.delete(id).await;
        crate::definition::draft::delete_all_formal_snapshots(
            ctx,
            crate::definition::draft::DefinitionKind::Trigger,
            id,
        )
        .await?;
        let _ = ctx.storage.template_usage.delete(id).await;
        crate::infra::dependency::remove_dependent_index(
            ctx,
            crate::definition::draft::DefinitionKind::Trigger,
            id,
        )
        .await;
    }
    Ok(deleted)
}

/// Export a template by name as a JSON string.
pub async fn export_template(ctx: &ApiContext, name: &str) -> ApiResult<String> {
    crate::template::export_by_name(&ctx.storage.trigger_template, name, "trigger_template").await
}

/// Import a template from a JSON string; returns the imported id.
pub async fn import_template(ctx: &ApiContext, json: &str) -> ApiResult<String> {
    let template: TriggerTemplateStorageMetadata = crate::template::parse_import(json)?;
    save(ctx, &template).await?;
    Ok(template.id.to_string())
}

/// Clone a trigger template under a server-generated id.
pub async fn clone_template(
    ctx: &ApiContext,
    id: &str,
    new_name: &str,
) -> ApiResult<TriggerTemplateStorageMetadata> {
    let source = get(ctx, id).await?;
    let now = wf_common::now();
    let cloned = TriggerTemplateStorageMetadata {
        producer: None,
        revision: 0,
        id: format!("cloned-{}", wf_common::generate_id()),
        name: new_name.to_string(),
        description: source.description,
        version: source.version,
        category: source.category,
        tags: source.tags,
        enabled: source.enabled,
        max_triggers: source.max_triggers,
        priority: source.priority,
        dispatch_mode: source.dispatch_mode,
        condition: source.condition,
        action_config: source.action_config,
        derived_from: Some(wf_types::workflow::definition::DefinitionDerivation::new(
            "trigger", id, now,
        )),
        created_at: now,
        updated_at: now,
    };
    save(ctx, &cloned).await?;
    Ok(cloned)
}

/// Infer the action type from the serialized action config's type:
/// `pause` / `stop` / `checkpoint` for the recognized action types,
/// `custom` otherwise.
pub fn infer_action_type(template: &TriggerTemplateStorageMetadata) -> &'static str {
    let action_type = template
        .action_config
        .as_ref()
        .and_then(|a| a.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    match action_type {
        "pause_workflow_execution" => "pause",
        "stop_workflow_execution" | "cancel_workflow_execution" => "stop",
        "create_checkpoint" => "checkpoint",
        _ => "custom",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_core::registry::Registry;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn make_template(id: &str, kind: &str) -> TriggerTemplateStorageMetadata {
        let (condition, producer) = match kind {
            "schedule" => (
                None,
                Some(wf_types::trigger::TriggerProducer::Schedule(
                    wf_types::trigger::ScheduleSpec {
                        cron: "0 2 * * *".to_string(),
                        tz: None,
                        target: wf_types::trigger::TriggerTarget::Create {
                            workflow_id: Some("w".to_string()),
                            agent_id: None,
                            input: None,
                        },
                        misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                        enabled: true,
                    },
                )),
            ),
            _ => (
                Some(serde_json::json!({"event_type": "AGENT_STARTED"})),
                None,
            ),
        };
        TriggerTemplateStorageMetadata {
            producer,
            revision: 0,
            id: id.into(),
            name: format!("template-{id}"),
            description: Some(format!("desc {id}")),
            version: None,
            category: Some("infra".into()),
            tags: Some(vec!["tag-a".into()]),
            enabled: true,
            max_triggers: Some(10),
            priority: Some(1),
            dispatch_mode: None,
            condition,
            action_config: None,
            created_at: 1000,
            updated_at: 1000,

            derived_from: None,
        }
    }

    #[tokio::test]
    async fn query_by_classification_category_tags_and_search() {
        let ctx = make_ctx();
        save(&ctx, &make_template("tt-1", "event")).await.unwrap();
        save(&ctx, &make_template("tt-2", "schedule"))
            .await
            .unwrap();

        let all = query(&ctx, None).await.unwrap();
        assert_eq!(all.len(), 2);

        let events = query_by_classification(&ctx, "event").await.unwrap();
        assert_eq!(events.len(), 1);

        let infra = query_by_category(&ctx, "infra").await.unwrap();
        assert_eq!(infra.len(), 2);

        let tagged = query_by_tags(&ctx, &["tag-a".to_string()]).await.unwrap();
        assert_eq!(tagged.len(), 2);

        let matches = search(&ctx, "desc tt-1").await.unwrap();
        assert_eq!(matches.len(), 1);
    }

    /// The formal save assigns revision one to a new row and increments
    /// it on every save; a replace carrying any other revision conflicts
    /// and leaves no preservation snapshot behind.
    #[tokio::test]
    async fn revision_advances_and_gates_replace() {
        let ctx = make_ctx();
        save(&ctx, &make_template("tt-rev", "event")).await.unwrap();
        let stored = get(&ctx, "tt-rev").await.unwrap();
        assert_eq!(stored.revision, 1);

        let mut stale = stored.clone();
        stale.name = "stale".into();
        stale.revision = 0;
        let err = replace(&ctx, &stale).await.unwrap_err();
        assert!(matches!(err, crate::ApiError::Conflict(_)), "{err:?}");
        assert!(
            crate::trigger::version::list_trigger_template_versions(&ctx, "tt-rev")
                .await
                .unwrap()
                .is_empty(),
            "a conflicted replace leaves no snapshot"
        );

        let mut update = stored.clone();
        update.name = "renamed".into();
        replace(&ctx, &update).await.unwrap();
        let replaced = get(&ctx, "tt-rev").await.unwrap();
        assert_eq!(replaced.revision, 2);
        assert_eq!(replaced.name, "renamed");
    }

    #[tokio::test]
    async fn summaries_get_delete_import_export() {
        let ctx = make_ctx();
        save(&ctx, &make_template("tt-1", "event")).await.unwrap();

        let summaries = summaries(&ctx, None).await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].classification, "event");

        let loaded = get(&ctx, "tt-1").await.unwrap();
        assert_eq!(loaded.name, "template-tt-1");

        let exported = export_template(&ctx, "template-tt-1").await.unwrap();
        let imported_id = import_template(&ctx, &exported).await.unwrap();
        assert_eq!(imported_id, "tt-1");

        assert!(delete(&ctx, "tt-1").await.unwrap());
        assert!(!delete(&ctx, "tt-1").await.unwrap());
    }

    #[tokio::test]
    async fn save_registers_template_in_memory() {
        let ctx = make_ctx();
        let template = make_template("tt-memory", "event");

        save(&ctx, &template).await.unwrap();

        assert!(ctx.registries.trigger_templates().has(&template.name));
        assert_eq!(
            ctx.registries
                .trigger_templates()
                .get(&template.name)
                .unwrap()
                .name,
            template.name
        );
    }

    #[test]
    fn classification_derives_from_producer_and_condition() {
        assert_eq!(make_template("c1", "schedule").classification(), "schedule");
        assert_eq!(make_template("c2", "event").classification(), "event");
        let mut conditionless = make_template("c3", "event");
        conditionless.condition = None;
        assert_eq!(conditionless.classification(), "conditionless");
        let mut expression = make_template("c4", "event");
        expression.condition = Some(serde_json::json!({"condition": "x > 1"}));
        assert_eq!(expression.classification(), "condition");
        let mut webhook = make_template("c5", "event");
        webhook.producer = Some(wf_types::trigger::TriggerProducer::Webhook(
            wf_types::trigger::WebhookSpec {
                auth: wf_types::trigger::WebhookAuth::None,
                input_mapping: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
            },
        ));
        assert_eq!(webhook.classification(), "webhook");
        let mut pause = make_template("tt-pause", "event");
        pause.action_config = Some(serde_json::json!({"type": "pause_workflow_execution"}));
        assert_eq!(infer_action_type(&pause), "pause");
        let mut stop = make_template("tt-stop", "event");
        stop.action_config = Some(serde_json::json!({"type": "stop_workflow_execution"}));
        assert_eq!(infer_action_type(&stop), "stop");
        let mut cancel = make_template("tt-cancel", "event");
        cancel.action_config = Some(serde_json::json!({"type": "cancel_workflow_execution"}));
        assert_eq!(infer_action_type(&cancel), "stop");

        let mut checkpoint = make_template("tt-cp", "event");
        checkpoint.action_config = Some(serde_json::json!({"type": "create_checkpoint"}));
        assert_eq!(infer_action_type(&checkpoint), "checkpoint");

        let mut custom = make_template("tt-custom", "event");
        custom.action_config = Some(serde_json::json!({"type": "notify_team"}));
        assert_eq!(infer_action_type(&custom), "custom");

        let bare = make_template("tt-bare2", "event");
        assert_eq!(infer_action_type(&bare), "custom");
    }
}
