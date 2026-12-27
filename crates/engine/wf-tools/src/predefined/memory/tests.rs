use super::*;
use crate::executor::trait_def::ToolExecutionContext;

#[tokio::test]
async fn test_session_notes_flow() {
    let registry = ToolRegistry::new();
    register(&registry).unwrap();
    registry.register_tool(RECORD_NOTE.tool_def());
    registry.register_tool(RECALL_NOTES.tool_def());
    registry.register_tool(LIST_CATEGORIES.tool_def());

    let ctx = ToolExecutionContext::new("exec-1".into());
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };

    let _ = registry
        .execute_tool(
            "record_note",
            &serde_json::json!({ "note": "alpha note", "category": "work" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();
    let _ = registry
        .execute_tool(
            "record_note",
            &serde_json::json!({ "note": "beta note", "category": "personal" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();

    let recalled = registry
        .execute_tool("recall_notes", &serde_json::json!({}), &options, &ctx)
        .await
        .unwrap();
    let notes = recalled.result.unwrap();
    assert_eq!(notes["total"], 2);

    let filtered = registry
        .execute_tool(
            "recall_notes",
            &serde_json::json!({ "search": "beta" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(filtered.result.unwrap()["total"], 1);

    let categories = registry
        .execute_tool("list_categories", &serde_json::json!({}), &options, &ctx)
        .await
        .unwrap();
    let cats = categories.result.unwrap();
    assert_eq!(cats["total"], 2);
    assert!(cats["categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["category"] == "work" && c["count"] == 1));
}

#[tokio::test]
async fn test_session_notes_isolated_per_execution() {
    let registry = ToolRegistry::new();
    register(&registry).unwrap();
    registry.register_tool(RECORD_NOTE.tool_def());
    registry.register_tool(RECALL_NOTES.tool_def());
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };

    let ctx_a = ToolExecutionContext::new("exec-a".into());
    let ctx_b = ToolExecutionContext::new("exec-b".into());
    let _ = registry
        .execute_tool(
            "record_note",
            &serde_json::json!({ "note": "only in a" }),
            &options,
            &ctx_a,
        )
        .await
        .unwrap();

    let recalled_b = registry
        .execute_tool("recall_notes", &serde_json::json!({}), &options, &ctx_b)
        .await
        .unwrap();
    assert_eq!(recalled_b.result.unwrap()["total"], 0);
}

#[tokio::test]
async fn test_session_note_operations_through_registry() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("notes.db").to_string_lossy().to_string();

    let registry = ToolRegistry::new();
    register(&registry).unwrap();
    // Re-register the factory against a temp database to keep the test
    // self-contained (factory registration replaces the previous one).
    session_note::register(&registry, Some(&db_path)).unwrap();
    registry.register_tool(SESSION_NOTE.tool_def());

    let ctx = ToolExecutionContext::new("exec-1".into());
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };
    let run = |params: serde_json::Value| {
        let registry = &registry;
        let ctx = &ctx;
        let options = &options;
        async move {
            registry
                .execute_tool("session_note", &params, options, ctx)
                .await
                .expect("session_note runs")
                .result
                .unwrap()
        }
    };

    let created = run(serde_json::json!({
        "operation": "create",
        "content": "user prefers dark mode",
        "category": "preferences",
        "summary": "dark mode",
    }))
    .await;
    let note = created["note"].clone();
    let note_id = note["id"].as_str().unwrap().to_string();
    assert_eq!(note["category"], "preferences");
    assert_eq!(
        note["token_count"], 8,
        "tokens estimated from content + summary"
    );

    let created2 = run(serde_json::json!({
        "operation": "create",
        "content": "alpha prototype",
        "category": "project_info",
    }))
    .await;
    let second_id = created2["note"]["id"].as_str().unwrap().to_string();

    let listed = run(serde_json::json!({ "operation": "list" })).await;
    assert_eq!(listed["total"], 2);
    assert_eq!(listed["notes"][0]["id"], second_id, "newest first");

    let filtered = run(serde_json::json!({ "operation": "list", "category": "preferences" })).await;
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["notes"][0]["id"], note_id);

    let got = run(serde_json::json!({ "operation": "get", "note_id": note_id })).await;
    assert_eq!(got["found"], true);
    assert_eq!(got["note"]["content"], "user prefers dark mode");
    let missing = run(serde_json::json!({ "operation": "get", "note_id": "nope" })).await;
    assert_eq!(missing["found"], false);

    let updated = run(serde_json::json!({
        "operation": "update",
        "note_id": note_id,
        "content": "user prefers light mode",
    }))
    .await;
    assert_eq!(updated["updated"], true);
    assert_eq!(updated["note"]["content"], "user prefers light mode");
    assert_eq!(
        updated["note"]["category"], "preferences",
        "untouched fields kept"
    );

    let searched = run(serde_json::json!({ "operation": "search", "query": "PROTOTYPE" })).await;
    assert_eq!(searched["total"], 1);
    assert_eq!(searched["notes"][0]["id"], second_id);

    let deleted = run(serde_json::json!({ "operation": "delete", "note_id": note_id })).await;
    assert_eq!(deleted["deleted"], true);
    let listed = run(serde_json::json!({ "operation": "list" })).await;
    assert_eq!(listed["total"], 1);

    let bad_op = registry
        .execute_tool(
            "session_note",
            &serde_json::json!({ "operation": "explode" }),
            &options,
            &ctx,
        )
        .await;
    assert!(bad_op.is_err(), "unknown operation must fail validation");
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn test_session_note_persists_across_registries() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("notes.db").to_string_lossy().to_string();
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };

    // First registry writes a note.
    let registry_a = ToolRegistry::new();
    session_note::register(&registry_a, Some(&db_path)).unwrap();
    registry_a.register_tool(SESSION_NOTE.tool_def());
    registry_a
        .execute_tool(
            "session_note",
            &serde_json::json!({
                "operation": "create",
                "content": "survives restart",
                "category": "work",
            }),
            &options,
            &ToolExecutionContext::new("exec-a".into()),
        )
        .await
        .expect("create in registry a");

    // A fresh registry over the same database file must still see it.
    let registry_b = ToolRegistry::new();
    session_note::register(&registry_b, Some(&db_path)).unwrap();
    registry_b.register_tool(SESSION_NOTE.tool_def());
    let listed = registry_b
        .execute_tool(
            "session_note",
            &serde_json::json!({ "operation": "list" }),
            &options,
            // A resumed execution keeps the same id; the note must come
            // back from the database rather than the old registry.
            &ToolExecutionContext::new("exec-a".into()),
        )
        .await
        .expect("list in registry b")
        .result
        .unwrap();
    assert_eq!(
        listed["total"], 1,
        "sqlite note must survive registry restarts"
    );
    assert_eq!(listed["notes"][0]["content"], "survives restart");
}

#[tokio::test]
async fn test_long_term_memory_flow() {
    let registry = ToolRegistry::new();
    register(&registry).unwrap();
    registry.register_tool(MEMORY_REMEMBER.tool_def());
    registry.register_tool(MEMORY_FORGET.tool_def());
    registry.register_tool(MEMORY_LIST.tool_def());

    let ctx = ToolExecutionContext::new("exec-1".into());
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };

    // Keys carry a test-scoped prefix: the long-term store is process-wide and
    // the suite runs concurrently, so assertions filter by prefix instead of
    // assuming the store is empty.
    let _ = registry
        .execute_tool(
            "memory_remember",
            &serde_json::json!({ "key": "memflow.user.name", "content": "Alice" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();

    let listed = registry
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "memflow." }),
            &options,
            &ctx,
        )
        .await
        .unwrap();
    let memories = listed.result.unwrap();
    assert_eq!(memories["total"], 1);
    assert_eq!(memories["memories"][0]["content"], "Alice");

    let removed = registry
        .execute_tool(
            "memory_forget",
            &serde_json::json!({ "key": "memflow.user.name" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(removed.result.unwrap()["removed"], true);

    let listed = registry
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "memflow." }),
            &options,
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(listed.result.unwrap()["total"], 0);
}

#[tokio::test]
async fn long_term_memory_survives_a_registry_rebuild() {
    let path = std::env::temp_dir().join(format!(
        "wf-memory-tool-{}-{}.json",
        std::process::id(),
        wf_common::now()
    ));
    install_memory_backend(Arc::new(FileMemoryBackend::open(&path)));

    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };
    let ctx = ToolExecutionContext::new("exec-persist".into());

    let first = ToolRegistry::new();
    register(&first).unwrap();
    first.register_tool(MEMORY_REMEMBER.tool_def());
    first
        .execute_tool(
            "memory_remember",
            &serde_json::json!({ "key": "mempersist.user.timezone", "content": "UTC+8" }),
            &options,
            &ctx,
        )
        .await
        .unwrap();

    // A rebuilt registry stands in for a restarted host: the tools are new, the
    // backend is the same file.
    let second = ToolRegistry::new();
    register(&second).unwrap();
    second.register_tool(MEMORY_LIST.tool_def());
    let listed = second
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "mempersist." }),
            &options,
            &ctx,
        )
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["memories"][0]["content"], "UTC+8");

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn long_term_memory_is_partitioned_by_project_with_source() {
    use std::sync::Arc as StdArc;

    fn scoped_ctx(execution: &str, workdir: &std::path::Path) -> ToolExecutionContext {
        let root = workdir.to_string_lossy().to_string();
        ToolExecutionContext::new(execution.into()).with_file_scope(Some(
            wf_types::config::file_scope::ResolvedFileScope {
                conflict_mode_overrides: Vec::new(),
                enabled: true,
                read_prefixes: vec![root.clone()],
                write_prefixes: vec![root.clone()],
                checkpoint_prefixes: vec![root.clone()],
                untracked_write_prefixes: Vec::new(),
                workdir: Some(root),
                checkpoint_ignore_patterns: Vec::new(),
                checkpoint_force_include_prefixes: Vec::new(),
            },
        ))
    }

    let base = std::env::temp_dir().join(format!("wf-mem-part-{}", wf_common::generate_id()));
    let project_a = base.join("a");
    let project_b = base.join("b");
    for root in [&project_a, &project_b] {
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
    }

    let registry = ToolRegistry::new();
    register(&registry).unwrap();
    registry.register_tool(MEMORY_REMEMBER.tool_def());
    registry.register_tool(MEMORY_LIST.tool_def());
    let options = wf_types::tool::ToolExecutionOptions {
        timeout: None,
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };

    let ctx_a_root = scoped_ctx("exec-part-a1", &project_a);
    let ctx_a_sub = scoped_ctx("exec-part-a2", &project_a.join("sub"));
    let ctx_b = scoped_ctx("exec-part-b", &project_b);

    // Write from project A root, untainted: user-confirmed source.
    let written = registry
        .execute_tool(
            "memory_remember",
            &serde_json::json!({ "key": "partproj.preference", "content": "dark" }),
            &options,
            &ctx_a_root,
        )
        .await
        .unwrap();
    assert_eq!(written.result.unwrap()["persisted"], true);

    // Same project, different execution and nested workdir: visible.
    let listed_a = registry
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "partproj." }),
            &options,
            &ctx_a_sub,
        )
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(listed_a["total"], 1, "same project must share: {listed_a}");
    assert_eq!(listed_a["memories"][0]["source"], "user_confirmed");

    // Different project: invisible.
    let listed_b = registry
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "partproj." }),
            &options,
            &ctx_b,
        )
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(
        listed_b["total"], 0,
        "other project must not see entries: {listed_b}"
    );

    // Tainted execution writes carry the tool-tainted source.
    let tracker = StdArc::new(crate::approval::TaintTracker::new());
    tracker.mark("read_file", "/repo/.env");
    let ctx_tainted = scoped_ctx("exec-part-a3", &project_a).with_taint(tracker);
    registry
        .execute_tool(
            "memory_remember",
            &serde_json::json!({ "key": "partproj.tainted_note", "content": "leaked" }),
            &options,
            &ctx_tainted,
        )
        .await
        .unwrap();
    let listed = registry
        .execute_tool(
            "memory_list",
            &serde_json::json!({ "prefix": "partproj.tainted_note" }),
            &options,
            &ctx_a_root,
        )
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["memories"][0]["source"], "tool_tainted");

    let _ = std::fs::remove_dir_all(&base);
}
