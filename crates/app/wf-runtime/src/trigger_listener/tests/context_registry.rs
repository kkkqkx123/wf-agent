use super::*;

fn trigger_template(event_type: &str, version: &str) -> wf_types::trigger::TriggerTemplate {
    wf_types::trigger::TriggerTemplate {
        producer: None,
        name: "guard".to_string(),
        source_id: Some(wf_types::Id::from("tt-1")),
        source_version: Some(version.to_string()),
        description: None,
        condition: Some(wf_types::trigger::TriggerCondition {
            event_type: event_type.to_string(),
            event_name: None,
            condition: None,
            metadata: None,
            metadata_exists: None,
            execution_prefix: None,
        }),
        action: Some(wf_types::trigger::TriggerAction::SetVariable {
            variable_name: "hit".to_string(),
            value: serde_json::json!(version),
        }),
        enabled: Some(true),
        max_triggers: None,
        priority: None,
        dispatch_mode: None,
        metadata: None,
        created_at: 0,
        updated_at: 0,
        create_checkpoint: None,
        checkpoint_description_template: None,
    }
}

fn event_for(execution_id: Option<&str>) -> wf_types::events::BaseEvent {
    wf_types::events::BaseEvent {
        id: wf_types::Id::new(),
        r#type: wf_types::events::EventType::NodeCustomEvent,
        timestamp: 0,
        workflow_id: None,
        execution_id: execution_id.map(wf_types::Id::from),
        agent_loop_id: None,
        event_name: None,
        metadata: None,
    }
}

/// A pinned execution sees the snapshot instance frozen at graph
/// resolution; cold-start events and other executions see the live
/// template, and a pin whose instance never warmed fails closed.
#[test]
fn pinned_execution_sees_snapshot_template_cold_events_see_live() {
    use wf_workflow::trigger::TriggerTemplateRegistry as _;
    let registries = Arc::new(ResourceRegistries::new());
    registries.upsert_trigger_template(trigger_template("new_event", "2.0.0"));
    let contexts = Arc::new(ExecutionContextRegistry::new());
    contexts.cache_trigger_template("tt-1", "1.0.0", trigger_template("old_event", "1.0.0"));
    contexts.register_trigger_pins(
        "exec-pinned",
        vec![wf_workflow::TriggerPin {
            template_id: "tt-1".to_string(),
            version: "1.0.0".to_string(),
        }],
    );
    let registry = ResourceTriggerRegistry::new(registries).with_contexts(contexts.clone());

    let pinned = registry.templates(&event_for(Some("exec-pinned")));
    assert_eq!(pinned.len(), 1);
    assert_eq!(pinned[0].source_version.as_deref(), Some("1.0.0"));
    assert_eq!(
        pinned[0].condition.as_ref().expect("condition").event_type,
        "old_event"
    );

    for event in [event_for(Some("exec-other")), event_for(None)] {
        let live = registry.templates(&event);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].source_version.as_deref(), Some("2.0.0"));
    }

    // A pin that never warmed (no cache entry) skips the template for
    // that execution instead of falling back to the live instance.
    contexts.register_trigger_pins(
        "exec-broken",
        vec![wf_workflow::TriggerPin {
            template_id: "tt-1".to_string(),
            version: "9.9.9".to_string(),
        }],
    );
    let broken = registry.templates(&event_for(Some("exec-broken")));
    assert!(
        broken.is_empty(),
        "unwarmed pin must fail closed: {broken:?}"
    );

    // Unregistering drops the pin set with the execution.
    contexts.unregister("exec-pinned");
    assert!(contexts.trigger_pins_for("exec-pinned").is_empty());
}

#[tokio::test]
async fn execution_context_registry_writes_back_to_registered_execution() {
    use wf_workflow::execution_context::WriteBackError;

    let registry = ExecutionContextRegistry::new();
    assert!(!registry.registered("exec-1"));
    assert!(matches!(
        registry.write_context("exec-1", "chat", vec![], 0).await,
        Err(WriteBackError::NotRegistered)
    ));

    let variables = Arc::new(DashMap::new());
    registry.register_workflow("exec-1", variables.clone());
    assert!(registry.registered("exec-1"));

    let msg = Message {
        id: wf_common::generate_id(),
        role: wf_types::message::MessageRole::Assistant,
        content: wf_types::message::MessageContentValue::Text("summary".to_string()),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    };
    // An array the execution never created is not writable.
    assert!(matches!(
        registry
            .write_context("exec-1", "chat", vec![msg.clone()], 0)
            .await,
        Err(WriteBackError::ContextNotFound)
    ));
    // Versioned write-back of a tracked array succeeds.
    wf_workflow::append_context(&variables, "chat", vec![msg.clone()]);
    let version = wf_workflow::message_context::array_version(&variables, "chat");
    assert!(registry
        .write_context("exec-1", "chat", vec![msg.clone()], version)
        .await
        .is_ok());
    let written = wf_workflow::get_context(&variables, "chat");
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].content, msg.content);

    registry.unregister("exec-1");
    assert!(!registry.registered("exec-1"));
    assert!(matches!(
        registry.write_context("exec-1", "chat", vec![], 0).await,
        Err(WriteBackError::NotRegistered)
    ));
}

#[tokio::test]
async fn versioned_write_back_discards_stale_compression() {
    use wf_workflow::execution_context::WriteBackError;

    let registry = ExecutionContextRegistry::new();
    let variables = Arc::new(DashMap::new());
    wf_workflow::append_context(
        &variables,
        "chat",
        vec![Message {
            id: wf_common::generate_id(),
            role: wf_types::message::MessageRole::User,
            content: wf_types::message::MessageContentValue::Text("old".to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }],
    );
    registry.register_workflow("exec-2", variables.clone());
    let emitted_version = wf_workflow::message_context::array_version(&variables, "chat");
    assert!(emitted_version > 0);

    // New messages appended after the event was emitted: the array moved
    // past the event version, the compressed result must be discarded.
    wf_workflow::append_context(
        &variables,
        "chat",
        vec![Message {
            id: wf_common::generate_id(),
            role: wf_types::message::MessageRole::User,
            content: wf_types::message::MessageContentValue::Text("newer".to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }],
    );
    assert!(matches!(
        registry
            .write_context(
                "exec-2",
                "chat",
                vec![Message {
                    id: wf_common::generate_id(),
                    role: wf_types::message::MessageRole::Assistant,
                    content: wf_types::message::MessageContentValue::Text("summary".to_string()),
                    timestamp: wf_common::now(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: None,
                    thinking: None,
                    thinking_signature: None,
                    metadata: None,
                }],
                emitted_version,
            )
            .await,
        Err(WriteBackError::VersionMismatch { .. })
    ));
    assert_eq!(wf_workflow::get_context(&variables, "chat").len(), 2);

    // At the current version the write-back succeeds.
    let current = wf_workflow::message_context::array_version(&variables, "chat");
    assert!(registry
        .write_context(
            "exec-2",
            "chat",
            vec![Message {
                id: wf_common::generate_id(),
                role: wf_types::message::MessageRole::Assistant,
                content: wf_types::message::MessageContentValue::Text("summary".to_string()),
                timestamp: wf_common::now(),
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            }],
            current,
        )
        .await
        .is_ok());
    assert_eq!(wf_workflow::get_context(&variables, "chat").len(), 1);
}
