//! Custom resource source configuration (`resources.toml`).
//!
//! Declares the external resource definition files (tools, triggers, prompts,
//! workflows, agent templates, node templates, fragments, tool descriptions)
//! that the runtime loads through `ResourceConfig.custom_source` at
//! bootstrap. Every field is optional: an absent key leaves that resource
//! kind unloaded, and an absent file disables the custom source entirely.
//!
//! The struct mirrors `wf_resource::CustomResourcesPresetConfig` field by
//! field; `wf-config` stays independent of the engine crate and `wf-runtime`
//! maps one into the other when wiring `ResourceConfig.custom_source`.

use serde::{Deserialize, Serialize};

use crate::error::{ConfigError, ConfigResult};

/// Strictness applied while loading custom resource definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomResourcesValidationLevel {
    /// Reject the first invalid definition.
    Strict,
    /// Skip invalid definitions with a warning (engine default).
    #[default]
    Lenient,
}

/// `resources.toml`: file locations of external resource definitions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourcesConfig {
    /// Master switch; `None` and `Some(true)` both enable loading.
    pub enabled: Option<bool>,
    /// Directory relative `*_path` entries resolve against. Relative values
    /// anchor at the project root (falling back to the settings directory),
    /// matching the config layer that declared the file.
    pub base_dir: Option<String>,
    pub tools_path: Option<String>,
    pub triggers_path: Option<String>,
    pub prompts_path: Option<String>,
    pub workflows_path: Option<String>,
    pub agent_templates_path: Option<String>,
    pub node_templates_path: Option<String>,
    pub fragments_path: Option<String>,
    pub tool_descriptions_path: Option<String>,
    pub validation_level: Option<CustomResourcesValidationLevel>,
}

impl ResourcesConfig {
    /// Whether the master switch permits loading. Absent means enabled so a
    /// file that only lists paths works without an extra flag.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    /// Whether any resource file path is configured.
    pub fn has_any_source(&self) -> bool {
        [
            &self.tools_path,
            &self.triggers_path,
            &self.prompts_path,
            &self.workflows_path,
            &self.agent_templates_path,
            &self.node_templates_path,
            &self.fragments_path,
            &self.tool_descriptions_path,
        ]
        .iter()
        .any(|path| path.as_deref().is_some_and(|p| !p.trim().is_empty()))
    }
}

/// Validate a resources config: every declared path must be non-empty.
pub fn validate_resources_config(config: &ResourcesConfig) -> ConfigResult<()> {
    let fields: [(&str, &Option<String>); 9] = [
        ("base_dir", &config.base_dir),
        ("tools_path", &config.tools_path),
        ("triggers_path", &config.triggers_path),
        ("prompts_path", &config.prompts_path),
        ("workflows_path", &config.workflows_path),
        ("agent_templates_path", &config.agent_templates_path),
        ("node_templates_path", &config.node_templates_path),
        ("fragments_path", &config.fragments_path),
        ("tool_descriptions_path", &config.tool_descriptions_path),
    ];
    for (name, value) in fields {
        if let Some(raw) = value {
            if raw.trim().is_empty() {
                return Err(ConfigError::Validation(format!(
                    "resources.{name} must not be empty"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_declared_paths_and_defaults() {
        let raw = r#"
enabled = true
base_dir = ".wf/resources"
workflows_path = "plan.workflows.json"
agent_templates_path = "planner.agents.json"
validation_level = "strict"
"#;
        let config: ResourcesConfig = toml::from_str(raw).expect("resources.toml parses");
        assert!(config.is_enabled());
        assert!(config.has_any_source());
        assert_eq!(config.base_dir.as_deref(), Some(".wf/resources"));
        assert_eq!(
            config.workflows_path.as_deref(),
            Some("plan.workflows.json")
        );
        assert_eq!(
            config.agent_templates_path.as_deref(),
            Some("planner.agents.json")
        );
        assert_eq!(
            config.validation_level,
            Some(CustomResourcesValidationLevel::Strict)
        );
        assert!(validate_resources_config(&config).is_ok());
    }

    #[test]
    fn empty_config_is_disabled_for_loading_by_source_presence() {
        let config = ResourcesConfig::default();
        assert!(config.is_enabled());
        assert!(!config.has_any_source());
        assert!(!ResourcesConfig {
            enabled: Some(false),
            ..ResourcesConfig::default()
        }
        .is_enabled());
    }

    #[test]
    fn rejects_blank_paths_and_unknown_validation_level() {
        let config = ResourcesConfig {
            tools_path: Some("  ".to_string()),
            ..ResourcesConfig::default()
        };
        assert!(validate_resources_config(&config).is_err());

        let parsed = toml::from_str::<ResourcesConfig>(r#"validation_level = "relaxed""#);
        assert!(parsed.is_err());
    }
}
