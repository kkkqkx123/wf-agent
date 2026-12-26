use super::*;
use std::io::Write;
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn setup_test_project(dir: &Path) {
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::create_dir_all(&infra).unwrap();

    let mut f = std::fs::File::create(infra.join("storage.toml")).unwrap();
    writeln!(f, "type = \"sqlite\"\n[sqlite]\ndb_path = \"./test.db\"").unwrap();

    let mut f = std::fs::File::create(infra.join("metrics.toml")).unwrap();
    writeln!(f, "enabled = true\nreporting_interval = 5000").unwrap();
}

fn clear_wf_env_vars() {
    for var in [
        "WF_STORAGE_TYPE",
        "WF_STORAGE_SQLITE_DB_PATH",
        "WF_METRICS_ENABLED",
        "WF_AGENT_MAX_ITERATIONS_CAP",
        "WF_AGENT_DEFAULT_MAX_ITERATIONS",
        "WF_AGENT_MAX_CONCURRENT",
        "WF_AGENT_MAX_SUB_AGENT_DEPTH",
        "WF_AGENT_MAX_PAUSE_DURATION_MS",
        "WF_WORKFLOW_LOOP_MAX_ITERATIONS_CAP",
        "WF_WORKFLOW_LOOP_DEFAULT_MAX_ITERATIONS",
        "WF_WORKFLOW_MAX_NAVIGATION_MULTIPLIER",
        "WF_WORKFLOW_CYCLE_MAX_REVISITS_PER_NODE",
        "WF_EXEC_NODE_TIMEOUT_MS",
        "WF_EXEC_MAX_EXECUTION_TIME_MS",
        "WF_FILE_CHECKPOINT_ENABLED",
        "WF_FILE_CHECKPOINT_WORKSPACE_ROOT",
        "WF_FILE_CHECKPOINT_MANUAL_WATCH",
        "WF_FILE_CHECKPOINT_MANUAL_POLL_MS",
        "WF_FILE_CHECKPOINT_GC_INTERVAL_SECS",
        "WF_SANDBOX_MODE",
        "WF_RESOURCES_ENABLED",
        "WF_RESOURCES_BASE_DIR",
    ] {
        std::env::remove_var(var);
    }
}

#[test]
fn test_assemble_from_project_dir() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-{}-assemble", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();

    assert_eq!(config.storage.storage_type, StorageType::Sqlite);
    let sqlite = config.storage.sqlite.as_ref().unwrap();
    assert_eq!(sqlite.db_path, "./test.db");
    assert_eq!(config.metrics.reporting_interval, Some(5000));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_metrics_toml_matches_schema() {
    // A project-layer `metrics.toml` parses against the current
    // `MetricsConfig` schema (no removed `template_metrics` section,
    // new fields present). Temp fixtures only: tests never depend on
    // repository files.
    let dir = std::env::temp_dir().join(format!("wf-orch-metrics-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::create_dir_all(&infra).unwrap();
    std::fs::write(
        infra.join("metrics.toml"),
        "enabled = true\nretention_ms = 3600000\n\
         [anomaly_thresholds]\nmax_error_count = 100\nmin_success_rate = 0.8\n\
         [subgraph_metrics]\nbuffer_size = 100\nflush_interval = 5000\n",
    )
    .unwrap();
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    let metrics = config.metrics;
    assert_eq!(metrics.enabled, Some(true));
    assert_eq!(metrics.retention_ms, Some(3_600_000));
    let thresholds = metrics.anomaly_thresholds.unwrap();
    assert_eq!(thresholds.max_error_count, Some(100));
    assert!((thresholds.min_success_rate.unwrap() - 0.8).abs() < 1e-9);
    assert!(metrics.subgraph_metrics.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_defaults_when_no_files() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();

    assert_eq!(config.storage.storage_type, StorageType::Sqlite);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_with_overrides() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-override-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    let overrides = ConfigOverrides {
        metrics: Some(MetricsConfig {
            enabled: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };

    let config = ConfigOrchestrator::assemble(Some(&dir), Some(overrides)).unwrap();
    assert_eq!(config.metrics.enabled, Some(false));
    assert_eq!(config.storage.storage_type, StorageType::Sqlite);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_env_override() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_STORAGE_TYPE", "memory");
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    assert_eq!(config.storage.storage_type, StorageType::Memory);
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_limits_env_override() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-limits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_AGENT_MAX_ITERATIONS_CAP", "500");
    std::env::set_var("WF_WORKFLOW_LOOP_MAX_ITERATIONS_CAP", "3000");
    std::env::set_var("WF_EXEC_NODE_TIMEOUT_MS", "15000");
    std::env::set_var("WF_EXEC_MAX_EXECUTION_TIME_MS", "120000");
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    let agent = config.limits.agent.as_ref().unwrap();
    let workflow = config.limits.workflow.as_ref().unwrap();
    let defaults = config.limits.execution_defaults.as_ref().unwrap();
    assert_eq!(agent.max_iterations_cap, Some(500));
    assert_eq!(workflow.loop_max_iterations_cap, Some(3000));
    assert_eq!(defaults.node_timeout_ms, Some(15000));
    assert_eq!(defaults.max_execution_time_ms, Some(120000));
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_builder_custom_infra_dir() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-builder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let custom_infra = dir.join("custom").join("infra");
    std::fs::create_dir_all(&custom_infra).unwrap();

    let mut f = std::fs::File::create(custom_infra.join("storage.toml")).unwrap();
    writeln!(f, "type = \"postgres\"\n[postgres]\nhost = \"localhost\"\nport = 5432\nusername = \"user\"\npassword = \"pass\"\ndatabase = \"test\"").unwrap();

    let config = ConfigOrchestratorBuilder::new(Some(&dir))
        .infra_dir(&custom_infra)
        .build()
        .assemble(None)
        .unwrap();

    assert_eq!(config.storage.storage_type, StorageType::Postgres);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_load_default_infrastructure_configs_uses_fixed_filenames() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-default-preset-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    let config = load_default_infrastructure_configs(Some(&dir)).unwrap();
    assert_eq!(config.storage.storage_type, StorageType::Sqlite);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_new_domain_overrides() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-new-domain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    let overrides = ConfigOverrides {
        presets: Some(PresetsConfig {
            predefined_tools: None,
            predefined_prompts: None,
        }),
        tools: Some(ToolConfigs {
            read_file: Some(ReadFileConfig {
                workspace_dir: None,
                max_file_size: 1000,
                max_chars: 2000,
                max_lines: 50,
                enable_ignore: true,
                enable_protect: true,
                model_id: None,
            }),
            ..Default::default()
        }),
        file_checkpoint: Some(FileCheckpointConfig {
            enabled: true,
            workspace_root: Some("/data".to_string()),
            custom_ignore_patterns: None,
            storage: None,
            failure_behavior: wf_types::config::file_checkpoint::FailureBehavior::Error,
            ..Default::default()
        }),
        ..Default::default()
    };

    let config = ConfigOrchestrator::assemble(Some(&dir), Some(overrides)).unwrap();
    assert!(config.tools.read_file.is_some());
    assert_eq!(config.tools.read_file.as_ref().unwrap().max_file_size, 1000);
    assert!(config.file_checkpoint.enabled);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_full_bundle_assembly_from_layers() {
    // Settings and project layers merge with the project winning; missing
    // domains fall back to code defaults. Temp fixtures only.
    let dir = std::env::temp_dir().join(format!("wf-orch-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let settings_infra = dir.join("settings").join("infrastructure");
    let project_infra = dir.join("project").join(".wf").join("infrastructure");
    std::fs::create_dir_all(&settings_infra).unwrap();
    std::fs::create_dir_all(&project_infra).unwrap();
    std::fs::write(
        settings_infra.join("storage.toml"),
        "type = \"sqlite\"\n[sqlite]\ndb_path = \"./settings.db\"\n",
    )
    .unwrap();
    std::fs::write(
        project_infra.join("storage.toml"),
        "type = \"sqlite\"\n[sqlite]\ndb_path = \"./project.db\"\n",
    )
    .unwrap();
    std::fs::write(
        project_infra.join("tools.toml"),
        "[read_file]\nmax_file_size = 500000\n",
    )
    .unwrap();
    std::fs::write(
        settings_infra.join("file-checkpoint.toml"),
        "enabled = true\nworkspace_root = \"/repo\"\n",
    )
    .unwrap();
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let config = ConfigOrchestratorBuilder::new(Some(&dir.join("project")))
        .settings_dir(dir.join("settings"))
        .build()
        .assemble(None)
        .unwrap();

    // Project layer wins over the settings layer.
    assert_eq!(
        config.storage.sqlite.as_ref().unwrap().db_path,
        "./project.db"
    );
    // Settings layer fills domains the project leaves unset.
    assert!(
        config.tools.read_file.is_some(),
        "project tools.toml [read_file] must load"
    );
    assert_eq!(
        config.tools.read_file.as_ref().unwrap().max_file_size,
        500_000,
        "read_file defaults applied"
    );
    assert!(
        config.file_checkpoint.enabled,
        "settings file-checkpoint must load"
    );
    // Domains with no file anywhere fall back to code defaults.
    assert!(config
        .limits
        .agent
        .as_ref()
        .unwrap()
        .max_iterations_cap
        .is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_file_checkpoint_env_overrides() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-fc-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_FILE_CHECKPOINT_ENABLED", "true");
    std::env::set_var("WF_FILE_CHECKPOINT_WORKSPACE_ROOT", "/data/ws");
    std::env::set_var("WF_FILE_CHECKPOINT_MANUAL_WATCH", "true");
    std::env::set_var("WF_FILE_CHECKPOINT_MANUAL_POLL_MS", "5000");
    std::env::set_var("WF_FILE_CHECKPOINT_GC_INTERVAL_SECS", "3600");
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    assert!(config.file_checkpoint.enabled);
    assert_eq!(
        config.file_checkpoint.workspace_root.as_deref(),
        Some("/data/ws")
    );
    assert!(config.file_checkpoint.manual_watch);
    assert_eq!(config.file_checkpoint.manual_poll_ms, Some(5000));
    assert_eq!(config.file_checkpoint.gc_interval_secs, Some(3600));
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_unknown_tool_section_fails() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-tools-unknown-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);
    let infra_dir = dir.join(".wf").join("infrastructure");
    std::fs::write(infra_dir.join("tools.toml"), "[sheell]\nenabled = true\n").unwrap();

    let error = ConfigOrchestrator::assemble(Some(&dir), None).unwrap_err();
    assert!(error.to_string().contains("unknown [sheell] section"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_rejects_zero_poll_ms_from_env() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-fc-env-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_FILE_CHECKPOINT_MANUAL_POLL_MS", "0");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    std::env::set_var("WF_SANDBOX_MODE", "permissive-typo");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_rejects_invalid_env_values() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-env-invalid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_STORAGE_TYPE", "redis");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    std::env::set_var("WF_AGENT_MAX_CONCURRENT", "-1");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    std::env::set_var("WF_METRICS_ENABLED", "tru");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    std::env::set_var("WF_AGENT_DEFAULT_MAX_ITERATIONS", "2000");
    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_sandbox_mode_env_override() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-sbx-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    std::env::set_var("WF_SANDBOX_MODE", "lenient");
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    let sandbox = config
        .sandbox
        .expect("env mode materializes a sandbox config");
    assert_eq!(
        sandbox.mode,
        Some(wf_types::script::sandbox::SandboxMode::Lenient)
    );
    clear_wf_env_vars();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_assemble_sandbox_override_merges_and_revalidates() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-sbx-override-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);

    let overrides = ConfigOverrides {
        sandbox: Some(wf_types::script::sandbox::SandboxGlobalConfig {
            mode: Some(wf_types::script::sandbox::SandboxMode::Lenient),
            profiles: vec![],
            rules: vec![],
            default_profile: None,
            audit_logging: false,
        }),
        ..Default::default()
    };
    let config = ConfigOrchestrator::assemble(Some(&dir), Some(overrides)).unwrap();
    let sandbox = config.sandbox.expect("override yields a sandbox config");
    assert_eq!(
        sandbox.mode,
        Some(wf_types::script::sandbox::SandboxMode::Lenient)
    );
    assert!(!sandbox.audit_logging);

    let bad = ConfigOverrides {
        sandbox: Some(wf_types::script::sandbox::SandboxGlobalConfig {
            mode: None,
            profiles: vec![],
            rules: vec![wf_types::script::sandbox::SandboxProfileRule {
                match_field: wf_types::script::sandbox::SandboxRuleMatchField::Language,
                match_pattern: "shell".to_string(),
                profile: "does-not-exist".to_string(),
            }],
            default_profile: None,
            audit_logging: true,
        }),
        ..Default::default()
    };
    assert!(ConfigOrchestrator::assemble(Some(&dir), Some(bad)).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_update_domain_loads_and_programmatic_wins() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-prompt-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::write(
        infra.join("prompt-update.toml"),
        "policy = \"ask\"\nask_timeout_ms = 45000\ncompress_before_adopt = true\n",
    )
    .unwrap();

    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    assert_eq!(
        config.prompt_update.policy,
        Some(wf_types::config::prompt_update::PromptUpdatePolicy::Ask)
    );
    assert_eq!(config.prompt_update.ask_timeout_ms, Some(45_000));
    assert!(config.prompt_update.compress_before_adopt_enabled());

    // A programmatic override replaces the file value wholesale.
    let overrides = ConfigOverrides {
        prompt_update: Some(PromptUpdateConfig {
            policy: Some(wf_types::config::prompt_update::PromptUpdatePolicy::Snapshot),
            ..PromptUpdateConfig::default()
        }),
        ..Default::default()
    };
    let config = ConfigOrchestrator::assemble(Some(&dir), Some(overrides)).unwrap();
    assert_eq!(
        config.prompt_update.policy,
        Some(wf_types::config::prompt_update::PromptUpdatePolicy::Snapshot)
    );
    assert_eq!(config.prompt_update.ask_timeout_ms, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_update_invalid_policy_fails_assembly() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-prompt-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::write(infra.join("prompt-update.toml"), "policy = \"sometimes\"\n").unwrap();

    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resources_domain_loads_from_project_and_settings_layers() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-resources-{}", std::process::id()));
    let settings =
        std::env::temp_dir().join(format!("wf-orch-resources-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&settings);
    setup_test_project(&dir);

    // No resources.toml anywhere keeps the domain absent.
    let config = ConfigOrchestrator::assemble(Some(&dir), None).unwrap();
    assert!(config.resources.is_none());

    // Settings layer loads when the project layer is absent.
    let settings_infra = settings.join("infrastructure");
    std::fs::create_dir_all(&settings_infra).unwrap();
    std::fs::write(
        settings_infra.join("resources.toml"),
        "enabled = true\nworkflows_path = \"settings-workflows.json\"\n",
    )
    .unwrap();
    let config = ConfigOrchestratorBuilder::new(Some(&dir))
        .settings_dir(&settings)
        .build()
        .assemble(None)
        .unwrap();
    let resources = config.resources.expect("settings resources.toml loads");
    assert_eq!(
        resources.workflows_path.as_deref(),
        Some("settings-workflows.json")
    );
    assert!(resources.agent_templates_path.is_none());

    // Project layer wins on conflicting keys and keeps settings-only keys.
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::write(
        infra.join("resources.toml"),
        "base_dir = \".wf/resources\"\nagent_templates_path = \"planner.agents.json\"\n",
    )
    .unwrap();
    let config = ConfigOrchestratorBuilder::new(Some(&dir))
        .settings_dir(&settings)
        .build()
        .assemble(None)
        .unwrap();
    let resources = config.resources.expect("merged resources config");
    assert_eq!(resources.base_dir.as_deref(), Some(".wf/resources"));
    assert_eq!(
        resources.agent_templates_path.as_deref(),
        Some("planner.agents.json")
    );
    assert_eq!(
        resources.workflows_path.as_deref(),
        Some("settings-workflows.json")
    );

    // Programmatic override replaces the file value wholesale.
    let overrides = ConfigOverrides {
        resources: Some(ResourcesConfig {
            tools_path: Some("tools.json".to_string()),
            ..ResourcesConfig::default()
        }),
        ..Default::default()
    };
    let config = ConfigOrchestratorBuilder::new(Some(&dir))
        .settings_dir(&settings)
        .build()
        .assemble(Some(overrides))
        .unwrap();
    let resources = config.resources.expect("override resources config");
    assert_eq!(resources.tools_path.as_deref(), Some("tools.json"));
    assert!(resources.agent_templates_path.is_none());

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&settings);
}

#[test]
fn resources_domain_rejects_blank_paths() {
    let _lock = ENV_LOCK.lock().unwrap();
    clear_wf_env_vars();

    let dir = std::env::temp_dir().join(format!("wf-orch-resources-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    setup_test_project(&dir);
    let infra = dir.join(".wf").join("infrastructure");
    std::fs::write(infra.join("resources.toml"), "tools_path = \"  \"\n").unwrap();

    assert!(ConfigOrchestrator::assemble(Some(&dir), None).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
