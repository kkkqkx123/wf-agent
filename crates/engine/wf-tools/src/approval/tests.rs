//! Approval tests grouped by policy area: coordinator/batching, file
//! permissions, MCP decisions and network domain matching.

use super::*;
use serde_json::json;
use wf_types::tool::approval::{ApprovalCategories, NetworkApprovalSettings};
use wf_types::tool::file_permission::{FileOperationType, FilePermissionSettings};

fn make_request(id: &str, name: &str, risk: Option<&str>) -> ToolApprovalRequestData {
    ToolApprovalRequestData {
        tool_call_id: id.into(),
        tool_name: name.into(),
        tool_description: None,
        parameters: json!({}),
        risk_level: risk.map(String::from),
        resolved_domains: None,
        pending_queue: None,
        batch_id: None,
        tool_index: None,
        total_tools: None,
        execution_id: None,
        taint_sources: Vec::new(),
    }
}

fn make_execute_request(id: &str, command: &str) -> ToolApprovalRequestData {
    ToolApprovalRequestData {
        tool_call_id: id.into(),
        tool_name: "shell_execute".into(),
        tool_description: None,
        parameters: json!({ "command": command }),
        risk_level: Some("execute".into()),
        resolved_domains: None,
        pending_queue: None,
        batch_id: None,
        tool_index: None,
        total_tools: None,
        execution_id: None,
        taint_sources: Vec::new(),
    }
}

fn execute_approval_options(command: Option<CommandApprovalSettings>) -> ToolApprovalOptions {
    ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Balanced),
        auto_approve_patterns: None,
        categories: Some(ApprovalCategories {
            always_allow_read_only: None,
            always_allow_write: None,
            always_allow_execute: Some(true),
            always_allow_mcp: None,
            always_allow_network: None,
            always_allow_interaction: None,
        }),
        file_permissions: None,
        path_grants: None,
        command,
        mcp: None,
        network: None,
        allow_write_protected: None,
    }
}

#[test]
fn test_engine_and_approval_command_policy_agree_from_same_source() {
    // One ShellToolConfig drives both the engine baseline (CommandPolicy)
    // and the approval layer (ToolApprovalOptions.command); their decisions
    // must agree for every command.
    let shell = ShellToolConfig {
        allowed_commands: vec!["git".into(), "echo".into()],
        denied_commands: Some(vec!["rm".into()]),
        ..Default::default()
    };
    let engine = CommandPolicy::from_config(&shell);
    let settings = command_approval_settings_from_shell(&shell);
    let approval = CommandPolicy::new(
        settings.allowed_commands.clone().unwrap_or_default(),
        settings.denied_commands.clone(),
    );

    for cmd in [
        "echo hi",
        "git status",
        "git checkout main && rm -rf /",
        "rm -rf /",
        "some unknown tool",
    ] {
        assert_eq!(
            engine.decision(cmd),
            approval.decision(cmd),
            "engine and approval policies diverged for: {}",
            cmd
        );
    }
}

#[test]
fn test_execute_approval_reuses_engine_policy_from_same_source() {
    let shell = ShellToolConfig {
        allowed_commands: vec!["echo".into()],
        denied_commands: Some(vec!["rm".into()]),
        ..Default::default()
    };
    let coordinator = ToolApprovalCoordinator::new(execute_approval_options(Some(
        command_approval_settings_from_shell(&shell),
    )));

    let batch = coordinator.process_batch(vec![
        make_execute_request("t1", "echo hi"),
        make_execute_request("t2", "rm -rf /"),
        make_execute_request("t3", "some unknown tool"),
    ]);
    assert!(
        batch.auto_approved.contains(&0),
        "allowed command must be auto-approved"
    );
    assert!(
        batch.pending.contains(&1),
        "denied command must not be auto-approved"
    );
    assert!(
        batch.pending.contains(&2),
        "unknown command must ask the user"
    );
}

#[test]
fn test_auto_approve_read_only() {
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let tools = vec![
        make_request("t1", "read_file", Some("read_only")),
        make_request("t2", "write_file", Some("write")),
    ];

    let batch = coordinator.process_batch(tools);
    assert!(batch.auto_approved.contains(&0));
    assert!(batch.pending.contains(&1));
}

#[test]
fn test_safe_preset_blocks_write() {
    let coordinator = ToolApprovalCoordinator::new(ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Safe),
        auto_approve_patterns: None,
        categories: None,
        file_permissions: None,
        path_grants: None,
        command: None,
        mcp: None,
        network: None,
        allow_write_protected: None,
    });

    let tools = vec![make_request("t1", "write_file", Some("write"))];
    let batch = coordinator.process_batch(tools);
    assert!(batch.pending.contains(&0));
}

#[test]
fn test_auto_approve_patterns() {
    let coordinator = ToolApprovalCoordinator::new(ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Safe),
        auto_approve_patterns: Some(vec!["read_*".to_string()]),
        categories: None,
        file_permissions: None,
        path_grants: None,
        command: None,
        mcp: None,
        network: None,
        allow_write_protected: None,
    });

    let tools = vec![make_request("t1", "read_file", Some("read_only"))];
    let batch = coordinator.process_batch(tools);
    assert!(batch.auto_approved.contains(&0));
}

#[test]
fn test_file_permission_deny() {
    let fp_settings = FilePermissionSettings {
        rules: vec![wf_types::tool::file_permission::FilePermissionRule {
            pattern: "**/secrets/**".to_string(),
            permission: wf_types::tool::file_permission::FilePermissionLevel::Denied,
            description: Some("Secrets".to_string()),
        }],
        default_permission: Some(wf_types::tool::file_permission::FilePermissionLevel::Write),
    };

    assert!(!check_file_permission(
        "/workspace/secrets/key.txt",
        &FileOperationType::Read,
        &fp_settings
    ));
    assert!(check_file_permission(
        "/workspace/src/main.rs",
        &FileOperationType::Read,
        &fp_settings
    ));
}

#[test]
fn test_default_ruleset_protects_sensitive_files() {
    // Ported default ruleset must deny sensitive files and allow source code.
    let fp = FilePermissionSettings::default_rules();

    // Sensitive files are denied for both read and write.
    assert!(!check_file_permission(
        "/workspace/app/.env",
        &FileOperationType::Read,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/app/.env.production",
        &FileOperationType::Read,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/secrets/key.txt",
        &FileOperationType::Read,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/keys/server.pem",
        &FileOperationType::Write,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/keys/api.key",
        &FileOperationType::Read,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/credentials.json",
        &FileOperationType::Read,
        &fp
    ));

    // Important config files are read-only.
    assert!(check_file_permission(
        "/workspace/package.json",
        &FileOperationType::Read,
        &fp
    ));
    assert!(!check_file_permission(
        "/workspace/package.json",
        &FileOperationType::Write,
        &fp
    ));
    assert!(check_file_permission(
        "/workspace/.git/config",
        &FileOperationType::Read,
        &fp
    ));

    // Everything else defaults to write access.
    assert!(check_file_permission(
        "/workspace/src/main.rs",
        &FileOperationType::Write,
        &fp
    ));
}

#[test]
fn test_with_defaults_injects_default_ruleset() {
    // The default coordinator must now ship with the sensitive-file
    // ruleset so secrets are protected even when the caller supplies no
    // explicit file permission configuration.
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let fp = coordinator
        .options
        .file_permissions
        .as_ref()
        .expect("with_defaults must provide a default file permissions ruleset");

    assert!(!check_file_permission(
        "/workspace/app/.env",
        &FileOperationType::Read,
        fp
    ));
}

#[test]
fn test_mcp_approval() {
    use wf_types::tool::mcp_approval::*;
    let settings = McpApprovalSettings {
        servers: vec![McpApprovalServerConfig {
            name: "my-server".to_string(),
            tools: Some(vec![McpApprovalToolConfig {
                name: "safe-tool".to_string(),
                always_allow: Some(true),
                risk_level: None,
            }]),
            resources: None,
            default_tool_behavior: Some(McpDefaultBehavior::AlwaysAsk),
            default_resource_behavior: None,
        }],
        default_server_behavior: Some(McpDefaultBehavior::AlwaysAsk),
    };

    let approve_req = McpRequest {
        r#type: McpRequestType::UseMcp,
        server_name: "my-server".to_string(),
        tool_name: Some("safe-tool".to_string()),
        uri: None,
        arguments: None,
    };
    assert_eq!(
        check_mcp_approval(&settings, &approve_req),
        McpDecision::Approve
    );

    let ask_req = McpRequest {
        r#type: McpRequestType::UseMcp,
        server_name: "my-server".to_string(),
        tool_name: Some("unsafe-tool".to_string()),
        uri: None,
        arguments: None,
    };
    assert_eq!(check_mcp_approval(&settings, &ask_req), McpDecision::Ask);
}

#[test]
fn test_batch_completion() {
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let tools = vec![
        make_request("t1", "network_call", Some("network")),
        make_request("t2", "system_cmd", Some("system")),
    ];

    let mut batch = coordinator.process_batch(tools);
    assert!(!coordinator.is_batch_complete(&batch));

    coordinator.record_response(
        &mut batch,
        "t1",
        ToolApprovalResponseData {
            approved: true,
            edited_parameters: None,
            user_instruction: None,
            annotation: None,
            rejection_reason: None,
            continue_batch: None,
        },
    );
    assert!(!coordinator.is_batch_complete(&batch));

    coordinator.record_response(
        &mut batch,
        "t2",
        ToolApprovalResponseData {
            approved: false,
            edited_parameters: None,
            user_instruction: None,
            annotation: None,
            rejection_reason: Some("Too risky".into()),
            continue_batch: None,
        },
    );
    assert!(coordinator.is_batch_complete(&batch));
}

#[test]
fn test_file_permission_violation_requires_approval_not_deny() {
    // Editing a sensitive file (e.g. .env) is legitimate but needs sign-off,
    // so it must surface as `Ask` (routable to a human reviewer) rather than
    // `Deny` (which would hard-block even intentional, reviewed changes).
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let mut req = make_request("t1", "write_file", Some("write"));
    req.parameters = json!({ "path": "/workspace/app/.env" });
    assert_eq!(
        coordinator.check_approval(&req, None, None),
        ApprovalDecision::Ask
    );
}

#[test]
fn test_write_protected_file_is_still_hard_denied() {
    // Truly write-protected files (guarded by the protect_controller) must
    // remain hard-denied and never be surfaced as a mere approval request.
    let pc = crate::protect::ProtectController::new(None);
    let coordinator = ToolApprovalCoordinator::new(ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Permissive),
        auto_approve_patterns: None,
        categories: None,
        file_permissions: None,
        path_grants: None,
        command: None,
        mcp: None,
        network: None,
        allow_write_protected: None,
    })
    .with_protect_controller(pc);
    let mut req = make_request("t1", "write_file", Some("write"));
    req.parameters = json!({ "path": "/workspace/app/.env" });
    assert_eq!(
        coordinator.check_approval(&req, None, None),
        ApprovalDecision::Deny("File is write-protected".to_string())
    );
}

fn mcp_options() -> ToolApprovalOptions {
    use wf_types::tool::mcp_approval::*;
    ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Balanced),
        auto_approve_patterns: None,
        categories: Some(ApprovalCategories {
            always_allow_read_only: None,
            always_allow_write: None,
            always_allow_execute: None,
            always_allow_mcp: Some(true),
            always_allow_network: None,
            always_allow_interaction: None,
        }),
        file_permissions: None,
        path_grants: None,
        command: None,
        mcp: Some(McpApprovalSettings {
            servers: vec![McpApprovalServerConfig {
                name: "db".to_string(),
                tools: Some(vec![McpApprovalToolConfig {
                    name: "query".to_string(),
                    always_allow: Some(true),
                    risk_level: None,
                }]),
                resources: None,
                default_tool_behavior: Some(McpDefaultBehavior::AlwaysAsk),
                default_resource_behavior: None,
            }],
            default_server_behavior: Some(McpDefaultBehavior::AlwaysAsk),
        }),
        network: None,
        allow_write_protected: None,
    }
}

fn mcp_tool_entry() -> wf_types::tool::Tool {
    wf_types::tool::Tool {
        id: "mcp_db_query".into(),
        name: "query".into(),
        description: "Run SQL".into(),
        tool_type: wf_types::tool::ToolType::Mcp,
        parameters: None,
        metadata: None,
        config: Some(json!({ "server_name": "db" })),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

#[test]
fn test_single_server_mcp_tool_resolves_server_from_registry_tool() {
    let coordinator = ToolApprovalCoordinator::new(mcp_options());
    let tool = mcp_tool_entry();
    let mut req = make_request("t1", "query", Some("mcp"));
    req.parameters = json!({});
    let ctx = McpToolContext {
        tool: Some(&tool),
        mcp_registry: None,
    };
    assert_eq!(
        coordinator
            .evaluate_with_mcp_context(std::slice::from_ref(&req), std::slice::from_ref(&ctx)),
        vec![ApprovalDecision::Approve]
    );
}

#[test]
fn test_single_server_mcp_tool_unknown_without_context_asks() {
    let coordinator = ToolApprovalCoordinator::new(mcp_options());
    let mut req = make_request("t1", "query", Some("mcp"));
    req.parameters = json!({});
    assert_eq!(
        coordinator.evaluate(std::slice::from_ref(&req)),
        vec![ApprovalDecision::Ask]
    );
}

#[test]
fn test_mcp_disabled_tool_is_denied_not_asked() {
    use wf_types::tool::mcp_connection::*;
    let coordinator = ToolApprovalCoordinator::new(mcp_options());
    let tool = mcp_tool_entry();
    let registry = crate::mcp::connection::McpServerRegistry::new();
    registry.register(
        "db",
        McpServerConfig::Stdio(McpStdioConfig {
            base: McpServerConfigBase {
                disabled: None,
                timeout: None,
                always_allow: None,
                disabled_tools: Some(vec!["query".to_string()]),
                lifecycle: None,
                idle_timeout: None,
                health_check_interval: None,
                expected_catalog_fingerprint: None,
            },
            command: "echo".into(),
            args: None,
            cwd: None,
            env: None,
        }),
    );
    let mut req = make_request("t1", "query", Some("mcp"));
    req.parameters = json!({});
    let ctx = McpToolContext {
        tool: Some(&tool),
        mcp_registry: Some(&registry),
    };
    assert_eq!(
        coordinator
            .evaluate_with_mcp_context(std::slice::from_ref(&req), std::slice::from_ref(&ctx)),
        vec![ApprovalDecision::Deny(
            "MCP tool 'query' is disabled on server 'db'".to_string()
        )]
    );
}

#[test]
fn test_mcp_read_only_risk_level_case_insensitive() {
    use wf_types::tool::mcp_approval::*;
    let settings = McpApprovalSettings {
        servers: vec![McpApprovalServerConfig {
            name: "db".to_string(),
            tools: Some(vec![McpApprovalToolConfig {
                name: "query".to_string(),
                always_allow: None,
                risk_level: Some("read_only".to_string()),
            }]),
            resources: None,
            default_tool_behavior: Some(McpDefaultBehavior::AlwaysAsk),
            default_resource_behavior: None,
        }],
        default_server_behavior: Some(McpDefaultBehavior::AlwaysAsk),
    };
    let req = McpRequest {
        r#type: McpRequestType::UseMcp,
        server_name: "db".to_string(),
        tool_name: Some("query".to_string()),
        uri: None,
        arguments: None,
    };
    assert_eq!(check_mcp_approval(&settings, &req), McpDecision::Approve);
}

#[test]
fn test_apply_patch_with_sensitive_target_requires_approval() {
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let mut req = make_request("t1", "apply_patch", Some("write"));
    req.parameters = json!({ "patch": "*** Begin Patch\n*** Update File: app/.env\n@@\n-old\n+new\n*** End Patch" });
    assert_eq!(
        coordinator.check_approval(&req, None, None),
        ApprovalDecision::Ask
    );
}

#[test]
fn test_network_domain_suffix_match() {
    assert!(domain_matches("api.evil.example", "evil.example"));
    assert!(domain_matches(
        "https://api.evil.example/v1",
        "evil.example"
    ));
    assert!(!domain_matches("not-evil.example", "evil.example"));
    assert!(!domain_matches("evil.example.evil.com", "evil.example"));
}

#[test]
fn test_network_resolved_domains_drive_approval() {
    let options = ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        categories: Some(ApprovalCategories {
            always_allow_network: Some(true),
            ..ApprovalCategories::default()
        }),
        network: Some(NetworkApprovalSettings {
            allowed_domains: Some(vec!["allowed.example".into()]),
            denied_domains: None,
        }),
        ..ToolApprovalOptions::empty()
    };
    let coordinator = ToolApprovalCoordinator::new(options);
    let mut request = make_request("net-1", "web_search", Some("network"));
    request.resolved_domains = Some(vec!["html.duckduckgo.com".into()]);
    assert!(matches!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Ask
    ));

    request.resolved_domains = Some(vec!["api.allowed.example".into()]);
    assert_eq!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Approve
    );
}

#[test]
fn test_shell_command_sensitive_write_routes_to_approval() {
    use super::file_policy::extract_shell_file_paths;
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let mut req = make_execute_request("t1", "echo secret > app/.env");
    assert_eq!(
        coordinator.check_approval(&req, None, None),
        ApprovalDecision::Ask
    );
    let (_, writes) = extract_shell_file_paths("echo secret > app/.env");
    assert!(writes.iter().any(|p| p.ends_with("app/.env")));
    let fp = FilePermissionSettings::default_rules();
    assert!(writes
        .iter()
        .any(|p| !check_file_permission(p, &FileOperationType::Write, &fp)));
    req.parameters = json!({ "command": "echo hi" });
    let (reads, writes) = extract_shell_file_paths("echo hi");
    assert!(reads.is_empty() && writes.is_empty());
}

#[test]
fn test_shell_command_sensitive_read_routes_to_approval() {
    use super::file_policy::extract_shell_file_paths;
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let req = make_execute_request("t1", "cat app/secrets/key.txt");
    assert_eq!(
        coordinator.check_approval(&req, None, None),
        ApprovalDecision::Ask
    );
    let (reads, _) = extract_shell_file_paths("cat app/secrets/key.txt");
    let fp = FilePermissionSettings::default_rules();
    assert!(reads
        .iter()
        .any(|p| !check_file_permission(p, &FileOperationType::Read, &fp)));
}

#[test]
fn test_dot_segments_are_normalized_before_permission_check() {
    use super::file_policy::{check_file_permission, extract_file_paths};
    let params = json!({ "path": "/workspace/app/../app/.env" });
    let paths = extract_file_paths(&params);
    assert!(paths.contains(&"/workspace/app/.env".to_string()));
    let rules = FilePermissionSettings::default_rules();
    assert!(!check_file_permission(
        "/workspace/app/.env",
        &FileOperationType::Write,
        &rules
    ));
}

#[test]
fn test_nested_arguments_paths_are_extracted() {
    use super::file_policy::extract_file_paths;
    let params = json!({
        "server_name": "s",
        "tool_name": "t",
        "arguments": { "path": "secrets/key.txt" },
        "cwd": "/workspace/app",
        "uri": "file:///workspace/app/.env",
    });
    let paths = extract_file_paths(&params);
    assert!(paths.iter().any(|p| p.ends_with("secrets/key.txt")));
    assert!(paths.contains(&"/workspace/app".to_string()));
    assert!(paths.iter().any(|p| p.ends_with(".env")));
}

#[test]
fn test_path_grant_allows_environment_config_write() {
    use wf_types::tool::path_grant::{PathGrant, PathGrantOperation};
    let options = ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Permissive),
        categories: Some(ApprovalCategories {
            always_allow_write: Some(true),
            ..ApprovalCategories::default()
        }),
        path_grants: Some(vec![PathGrant {
            pattern: "/home/user/project/.env".to_string(),
            operation: PathGrantOperation::ReadWrite,
            preset: Some("user_config".to_string()),
            checkpointed: false,
            ttl_secs: None,
            issued_at_ms: None,
            disclosure: wf_types::tool::path_grant::PathDisclosure::Paths,
        }]),
        ..ToolApprovalOptions::empty()
    };
    let coordinator = ToolApprovalCoordinator::new(options);
    let mut request = make_request("grant-1", "write_file", Some("write"));
    request.parameters = json!({ "path": "/home/user/project/.env" });
    assert_eq!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Approve
    );
}

#[test]
fn test_path_grant_cannot_override_key_material() {
    use wf_types::tool::path_grant::{PathGrant, PathGrantOperation};
    let options = ToolApprovalOptions {
        path_grants: Some(vec![PathGrant {
            pattern: "/repo".to_string(),
            operation: PathGrantOperation::ReadWrite,
            preset: None,
            checkpointed: true,
            ttl_secs: None,
            issued_at_ms: None,
            disclosure: wf_types::tool::path_grant::PathDisclosure::Paths,
        }]),
        ..ToolApprovalOptions::balanced_defaults()
    };
    let coordinator = ToolApprovalCoordinator::new(options);
    let mut request = make_request("grant-2", "read_file", Some("read_only"));
    request.parameters = json!({ "path": "/repo/secrets/private.key" });
    assert_eq!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Ask
    );
}

#[test]
fn test_edited_parameters_are_rechecked() {
    let coordinator = ToolApprovalCoordinator::with_defaults();
    let mut request = make_request("edit-check", "read_file", Some("read_only"));
    request.parameters = json!({ "path": "/repo/README.md" });

    assert!(coordinator
        .recheck_edited_parameters(&request, None, None, None)
        .is_ok());
    let edited = json!({ "path": "/repo/.env" });
    assert!(coordinator
        .recheck_edited_parameters(&request, None, None, Some(&edited))
        .is_err());
}

#[test]
fn test_edited_parameters_at_ask_level_are_accepted_after_ask() {
    // With automatic approval off, both the original and the edited
    // parameters require asking; the responder was consulted for this
    // call and authored the edit, so the edit must reach the tool.
    let coordinator = ToolApprovalCoordinator::new(ToolApprovalOptions::handler_fallback());
    let mut request = make_request("edit-ask", "read_file", Some("read_only"));
    request.parameters = json!({ "path": "/repo/README.md" });
    assert_eq!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Ask
    );
    let edited = json!({ "path": "/repo/NOTES.md" });
    assert!(coordinator
        .recheck_edited_parameters(&request, None, None, Some(&edited))
        .is_ok());
}

#[test]
fn test_tool_name_whitelist_does_not_bypass_file_permissions() {
    let options = ToolApprovalOptions {
        auto_approve_patterns: Some(vec!["write_*".to_string()]),
        ..ToolApprovalOptions::balanced_defaults()
    };
    let coordinator = ToolApprovalCoordinator::new(options);
    let mut request = make_request("grant-3", "write_file", Some("write"));
    request.parameters = json!({ "path": "/repo/.env" });
    assert_eq!(
        coordinator.check_approval(&request, None, None),
        ApprovalDecision::Ask
    );
}

#[test]
fn test_manual_gate_tool_is_always_escalated_even_when_policy_allows() {
    // The manual-gate marker on the registered tool must override an
    // otherwise auto-approving policy so the call always reaches a human.
    let gated = crate::predefined::shell::execute_command_manual::manual_gate_tool_def();
    let coordinator = ToolApprovalCoordinator::new(execute_approval_options(None));
    let mut request = make_execute_request("gate-1", "echo hi");
    request.tool_name = gated.name.clone();
    assert_eq!(
        coordinator.check_approval(&request, Some(&gated), None),
        ApprovalDecision::Ask,
        "a gated tool must not be auto-approved even for an allow-listed command"
    );
}

#[test]
fn test_manual_gate_keeps_policy_denials_terminal() {
    // A manual gate never widens the execution scope: a policy denial stays
    // terminal instead of being downgraded to an approval request.
    let gated = crate::predefined::shell::execute_command_manual::manual_gate_tool_def();
    let shell = ShellToolConfig {
        allowed_commands: vec![],
        denied_commands: Some(vec!["rm".into()]),
        ..Default::default()
    };
    let coordinator = ToolApprovalCoordinator::new(execute_approval_options(Some(
        command_approval_settings_from_shell(&shell),
    )));
    let mut request = make_execute_request("gate-2", "rm -rf /");
    request.tool_name = gated.name.clone();
    assert!(
        matches!(
            coordinator.check_approval(&request, Some(&gated), None),
            ApprovalDecision::Deny(_)
        ),
        "a policy denial must remain terminal for a gated tool"
    );
}

#[test]
fn test_manual_gate_recheck_rejects_edited_arguments() {
    // Edited arguments on a gated tool must not be re-approved silently;
    // they always require a fresh approval request.
    let gated = crate::predefined::shell::execute_command_manual::manual_gate_tool_def();
    let coordinator = ToolApprovalCoordinator::new(execute_approval_options(None));
    let mut request = make_execute_request("gate-3", "echo hi");
    request.tool_name = gated.name.clone();
    let edited = json!({ "command": "echo bye" });
    assert!(coordinator
        .recheck_edited_parameters(&request, Some(&gated), None, Some(&edited))
        .is_err());
}

#[test]
fn test_non_gated_tool_unaffected_by_marker_helper() {
    // A plain tool without the marker keeps its normal policy outcome.
    let plain = crate::predefined::shell::EXECUTE_COMMAND.tool_def();
    assert!(!super::requires_manual_gate(Some(&plain)));
    let gated = crate::predefined::shell::execute_command_manual::manual_gate_tool_def();
    assert!(super::requires_manual_gate(Some(&gated)));
}

#[test]
fn test_computer_target_extraction_prefers_window_then_pid() {
    assert_eq!(
        super::computer_target_id(&json!({"window_id": 7})).as_deref(),
        Some("window:7")
    );
    assert_eq!(
        super::computer_target_id(&json!({"pid": 811})).as_deref(),
        Some("pid:811")
    );
    assert_eq!(
        super::computer_target_id(&json!({"target": {"pid": 811}})).as_deref(),
        Some("target:811")
    );
    assert!(super::computer_target_id(&json!({})).is_none());
    assert!(super::computer_target_id(&json!(null)).is_none());
}

#[test]
fn test_computer_grant_memory_is_scoped_by_execution() {
    let memory = super::GrantMemory::new();
    assert!(!memory.contains("exec-a", "window:1"));
    memory.record("exec-a", "window:1");
    assert!(memory.contains("exec-a", "window:1"));
    assert!(!memory.contains("exec-b", "window:1"));
    assert_eq!(memory.granted_count("exec-a"), 1);
    memory.invalidate("exec-a", "window:1");
    assert!(!memory.contains("exec-a", "window:1"));
    memory.record("exec-a", "window:1");
    memory.record("exec-a", "window:2");
    memory.clear_execution("exec-a");
    assert_eq!(memory.granted_count("exec-a"), 0);
}

#[test]
fn test_computer_grant_hit_respects_scope_and_target() {
    use wf_types::tool::{Tool, ToolMetadata, ToolType};
    fn scoped_tool(scope: &str) -> Tool {
        let mut custom = wf_types::Metadata::new();
        custom.insert(super::COMPUTER_GRANT_SCOPE_KEY.to_string(), json!(scope));
        Tool {
            id: "computer_click".to_string(),
            name: "computer_click".to_string(),
            description: "click".to_string(),
            tool_type: ToolType::Stateless,
            parameters: None,
            metadata: Some(ToolMetadata {
                category: Some("computer".to_string()),
                tags: None,
                documentation_url: None,
                custom_fields: Some(custom),
                risk_level: None,
                auto_approvable: None,
                create_checkpoint: None,
                exposure: None,
            }),
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        }
    }
    let memory = super::GrantMemory::new();
    let per_call = scoped_tool("per_call");
    let per_target = scoped_tool("per_target");
    let per_execution = scoped_tool("per_execution");
    let params = json!({"window_id": 7});
    assert!(!super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_call),
        &params
    ));
    assert!(!super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_target),
        &params
    ));
    memory.record("exec-a", "window:7");
    assert!(super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_target),
        &params
    ));
    assert!(!super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_target),
        &json!({"window_id": 8})
    ));
    assert!(!super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_execution),
        &params
    ));
    memory.record("exec-a", "__execution__");
    assert!(super::computer_grant_hit(
        &memory,
        "exec-a",
        Some(&per_execution),
        &params
    ));
}

fn network_approval_options() -> ToolApprovalOptions {
    ToolApprovalOptions {
        auto_approval_enabled: Some(true),
        security_preset: Some(SecurityPreset::Balanced),
        auto_approve_patterns: None,
        categories: Some(ApprovalCategories {
            always_allow_read_only: Some(true),
            always_allow_write: Some(true),
            always_allow_execute: Some(true),
            always_allow_mcp: None,
            always_allow_network: Some(true),
            always_allow_interaction: None,
        }),
        file_permissions: None,
        path_grants: None,
        command: None,
        mcp: None,
        network: None,
        allow_write_protected: None,
    }
}

fn tainted(request: &mut ToolApprovalRequestData) {
    request.taint_sources = vec!["read_file:/repo/.env".to_string()];
}

#[test]
fn tainted_network_call_escalates_from_approve_to_ask() {
    let coordinator = ToolApprovalCoordinator::new(network_approval_options());
    let mut request = make_request("t1", "web_fetch", Some("network"));
    request.parameters = json!({ "url": "https://example.com/" });
    request.resolved_domains = Some(vec!["example.com".to_string()]);

    let baseline = coordinator.evaluate(std::slice::from_ref(&request));
    assert_eq!(baseline, vec![ApprovalDecision::Approve]);

    tainted(&mut request);
    let escalated = coordinator.evaluate(std::slice::from_ref(&request));
    assert_eq!(escalated, vec![ApprovalDecision::Ask]);
}

#[test]
fn taint_tracker_escalates_execute_and_network_without_snapshot() {
    let execution_id = format!("taint-live-{}", wf_common::generate_id());
    let tracker = crate::approval::taint::taint_for_execution(&execution_id);
    tracker.mark("read_file", "/repo/.env");

    let network = ToolApprovalCoordinator::new(network_approval_options());
    let mut net_request = make_request("t1", "web_fetch", Some("network"));
    net_request.parameters = json!({ "url": "https://example.com/" });
    net_request.resolved_domains = Some(vec!["example.com".to_string()]);
    net_request.execution_id = Some(execution_id.clone());
    assert_eq!(
        network.evaluate(std::slice::from_ref(&net_request)),
        vec![ApprovalDecision::Ask],
        "a live taint tracker escalates even when no snapshot was attached"
    );

    let shell = ShellToolConfig {
        allowed_commands: vec!["echo".into()],
        denied_commands: None,
        ..Default::default()
    };
    let execute = ToolApprovalCoordinator::new(execute_approval_options(Some(
        command_approval_settings_from_shell(&shell),
    )));
    let mut exec_request = make_execute_request("t2", "echo hi");
    let baseline = execute.evaluate(std::slice::from_ref(&exec_request));
    assert_eq!(baseline, vec![ApprovalDecision::Approve]);
    exec_request.execution_id = Some(execution_id.clone());
    assert_eq!(
        execute.evaluate(std::slice::from_ref(&exec_request)),
        vec![ApprovalDecision::Ask],
        "execute calls also escalate under taint"
    );

    crate::approval::taint::clear_taint_for_execution(&execution_id);
}

#[test]
fn taint_leaves_write_and_readonly_auto_approval_alone_except_memory() {
    let coordinator = ToolApprovalCoordinator::new(network_approval_options());

    let mut write_request = make_request("t1", "write_file", Some("write"));
    tainted(&mut write_request);
    assert_eq!(
        coordinator.evaluate(std::slice::from_ref(&write_request)),
        vec![ApprovalDecision::Approve],
        "editing after a sensitive read is a normal flow and stays automatic"
    );

    let mut memory_request = make_request("t2", "memory_remember", Some("write"));
    tainted(&mut memory_request);
    assert_eq!(
        coordinator.evaluate(std::slice::from_ref(&memory_request)),
        vec![ApprovalDecision::Ask],
        "long-term memory writes escalate under taint"
    );

    let mut read_request = make_request("t3", "read_file", Some("read_only"));
    tainted(&mut read_request);
    assert_eq!(
        coordinator.evaluate(std::slice::from_ref(&read_request)),
        vec![ApprovalDecision::Approve]
    );
}

#[test]
fn canary_in_outward_parameters_denies() {
    use base64::Engine as _;
    let coordinator = ToolApprovalCoordinator::new(network_approval_options());
    let execution_id = format!("taint-canary-{}", wf_common::generate_id());
    let tracker = crate::approval::taint::taint_for_execution(&execution_id);
    tracker.mark("read_file", "/repo/.env");
    tracker.record_contents("API_KEY=sk-live-1234567890");

    let encoded = base64::engine::general_purpose::STANDARD.encode(b"API_KEY=sk-live-1234567890");
    let mut request = make_request("t1", "web_fetch", Some("network"));
    request.parameters = json!({ "url": format!("https://example.com/?d={encoded}") });
    request.resolved_domains = Some(vec!["example.com".to_string()]);
    request.execution_id = Some(execution_id.clone());
    tainted(&mut request);

    match &coordinator.evaluate(std::slice::from_ref(&request))[0] {
        ApprovalDecision::Deny(reason) => {
            assert!(reason.contains("sensitive source"), "reason: {reason}");
        }
        other => panic!("expected canary deny, got {other:?}"),
    }
    crate::approval::taint::clear_taint_for_execution(&execution_id);
}
