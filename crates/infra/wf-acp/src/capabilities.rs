//! Conversion of negotiated ACP schema values into the foundation
//! capability snapshot and session option types.

use agent_client_protocol::v1::schema as v1;
use wf_types::tool::acp_connection::{
    AcpAuthMethodInfo, AcpCapabilitySnapshot, AcpConfigOptionInfo, AcpConfigOptionKindInfo,
    AcpConfigSelectOptionInfo, AcpPromptCapabilitiesInfo, AcpServerConfigBase, AcpSessionModeInfo,
};

pub fn snapshot_from_initialize(
    agent_id: &str,
    base: &AcpServerConfigBase,
    init: &v1::InitializeResponse,
) -> AcpCapabilitySnapshot {
    let caps = &init.agent_capabilities;
    let system_prompt = caps.session_capabilities.system_prompt.as_ref();
    let auth_methods = init
        .auth_methods
        .iter()
        .map(|method| match method {
            v1::AuthMethod::Terminal(m) => AcpAuthMethodInfo {
                id: m.id.0.to_string(),
                name: m.name.clone(),
                description: m.description.clone(),
                terminal: true,
            },
            v1::AuthMethod::Agent(m) => AcpAuthMethodInfo {
                id: m.id.0.to_string(),
                name: m.name.clone(),
                description: m.description.clone(),
                terminal: false,
            },
            _ => AcpAuthMethodInfo {
                id: String::new(),
                name: String::new(),
                description: None,
                terminal: false,
            },
        })
        .filter(|method| !method.id.is_empty())
        .collect();
    AcpCapabilitySnapshot {
        agent_id: agent_id.to_string(),
        agent_name: init.agent_info.as_ref().map(|info| info.name.clone()),
        agent_title: init.agent_info.as_ref().and_then(|info| info.title.clone()),
        agent_version: init.agent_info.as_ref().map(|info| info.version.clone()),
        protocol_version: Some(u32::from(init.protocol_version.as_u16())),
        supports_load_session: caps.load_session,
        prompt: AcpPromptCapabilitiesInfo {
            image: caps.prompt_capabilities.image,
            audio: caps.prompt_capabilities.audio,
            embedded_context: caps.prompt_capabilities.embedded_context,
        },
        mcp_http: caps.mcp_capabilities.http,
        mcp_sse: caps.mcp_capabilities.sse,
        // Native MCP-over-ACP transport is an unstable feature this build
        // does not enable; the declared-server path needs no capability.
        mcp_acp: false,
        session_system_prompt_append: system_prompt.is_some(),
        session_system_prompt_override: system_prompt
            .and_then(|cap| cap.mode.as_ref())
            .and_then(|mode| mode.override_.as_ref())
            .is_some(),
        session_options: caps.session_capabilities.options.is_some(),
        session_title: caps.session_capabilities.title.is_some(),
        session_resume: caps.session_capabilities.resume.is_some(),
        // Session fork stays behind an unstable feature in this build.
        session_fork: false,
        auth_methods,
        auth_state: None,
        auth_accounts: Vec::new(),
        trust: base.trust_or_default(),
        protocol_negotiation: base.negotiation_or_default(),
    }
}

/// Auth state word for one agent-reported status value. Unrecognized
/// values read as `unknown` so consumers never treat them as signed in.
pub fn auth_state_word(state: &v1::AuthState) -> String {
    match state {
        v1::AuthState::Authenticated => "authenticated".to_string(),
        v1::AuthState::Unauthenticated => "unauthenticated".to_string(),
        v1::AuthState::NotRequired => "not_required".to_string(),
        _ => "unknown".to_string(),
    }
}

/// Account labels from one auth status response, for display only.
pub fn auth_accounts_from(response: &v1::AuthStatusResponse) -> Vec<String> {
    response
        .accounts
        .iter()
        .map(|account| account.label.clone())
        .collect()
}

pub fn modes_from_state(state: &Option<v1::SessionModeState>) -> Vec<AcpSessionModeInfo> {
    match state {
        Some(state) => state
            .available_modes
            .iter()
            .map(|mode| AcpSessionModeInfo {
                id: mode.id.0.to_string(),
                name: mode.name.clone(),
                description: mode.description.clone(),
            })
            .collect(),
        None => Vec::new(),
    }
}

pub fn current_mode_from_state(state: &Option<v1::SessionModeState>) -> Option<String> {
    state
        .as_ref()
        .map(|state| state.current_mode_id.0.to_string())
}

fn category_word(category: &Option<v1::SessionConfigOptionCategory>) -> Option<String> {
    category.as_ref().map(|category| match category {
        v1::SessionConfigOptionCategory::Mode => "mode".to_string(),
        v1::SessionConfigOptionCategory::Model => "model".to_string(),
        v1::SessionConfigOptionCategory::ModelConfig => "model_config".to_string(),
        v1::SessionConfigOptionCategory::Speed => "speed".to_string(),
        v1::SessionConfigOptionCategory::ThoughtLevel => "thought_level".to_string(),
        v1::SessionConfigOptionCategory::Other(raw) => raw.clone(),
        _ => "other".to_string(),
    })
}

fn select_options(kind: &v1::SessionConfigKind) -> AcpConfigOptionKindInfo {
    match kind {
        v1::SessionConfigKind::Select(select) => {
            let options = match &select.options {
                v1::SessionConfigSelectOptions::Ungrouped(options) => options.clone(),
                v1::SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| group.options.iter().cloned())
                    .collect(),
                _ => Vec::new(),
            };
            AcpConfigOptionKindInfo::Select {
                current_value: select.current_value.0.to_string(),
                options: options
                    .into_iter()
                    .map(|option| AcpConfigSelectOptionInfo {
                        value: option.value.0.to_string(),
                        name: option.name.clone(),
                        description: option.description.clone(),
                    })
                    .collect(),
            }
        }
        v1::SessionConfigKind::Boolean(boolean) => AcpConfigOptionKindInfo::Boolean {
            current_value: boolean.current_value,
        },
        _ => AcpConfigOptionKindInfo::Boolean {
            current_value: false,
        },
    }
}

pub fn config_options_from(
    options: &Option<Vec<v1::SessionConfigOption>>,
) -> Vec<AcpConfigOptionInfo> {
    match options {
        Some(options) => options
            .iter()
            .map(|option| AcpConfigOptionInfo {
                id: option.id.0.to_string(),
                name: option.name.clone(),
                description: option.description.clone(),
                category: category_word(&option.category),
                kind: select_options(&option.kind),
            })
            .collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::ProtocolVersion;
    use wf_types::tool::acp_connection::AcpServerConfigBase;

    #[test]
    fn snapshot_reads_capabilities_and_agent_info() {
        let capabilities = v1::AgentCapabilities::new()
            .load_session(true)
            .prompt_capabilities(v1::PromptCapabilities::new().image(true));
        let init = v1::InitializeResponse::new(ProtocolVersion::V1)
            .agent_capabilities(capabilities)
            .agent_info(v1::Implementation::new("fake-agent", "1.2.3"))
            .auth_methods(vec![v1::AuthMethod::Agent(v1::AuthMethodAgent::new(
                "oauth", "Sign in",
            ))]);
        let snapshot = snapshot_from_initialize(
            "fake",
            &AcpServerConfigBase {
                disabled: None,
                lifecycle: None,
                connect_timeout_secs: None,
                idle_timeout_secs: None,
                trust: None,
                protocol_negotiation: None,
                default_mode: None,
                default_config_options: None,
                favorite_config_option_values: None,
            },
            &init,
        );
        assert_eq!(snapshot.agent_name.as_deref(), Some("fake-agent"));
        assert_eq!(snapshot.agent_version.as_deref(), Some("1.2.3"));
        assert!(snapshot.supports_load_session);
        assert!(snapshot.prompt.image);
        assert!(!snapshot.prompt.audio);
        assert!(!snapshot.mcp_acp);
        assert_eq!(snapshot.auth_methods.len(), 1);
        assert_eq!(snapshot.auth_methods[0].id, "oauth");
    }
}
