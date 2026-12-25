//! Tool configuration processors: validation and transformation for the
//! built-in file tools (glob / list-files / read-file).
//!
//! The Rust form uses `ConfigResult` instead of a `{valid, errors}` pair,
//! and the identity `exportXxx` helpers are omitted.

use serde::{Deserialize, Serialize};

use crate::error::{ConfigError, ConfigResult};

// ── glob ──────────────────────────────────────────────────────────

/// Raw glob tool config as loaded from a config file (all optional).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GlobConfigInput {
    pub workspace_dir: Option<String>,
    pub max_results: Option<u32>,
    pub enable_ignore: Option<bool>,
}

/// Validated glob tool config with defaults applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_dir: Option<String>,
    pub max_results: u32,
    pub enable_ignore: bool,
}

const GLOB_MAX_RESULTS_DEFAULT: u32 = 50;

pub fn validate_glob_config(input: &GlobConfigInput) -> ConfigResult<()> {
    if let Some(max_results) = input.max_results {
        if max_results < 1 {
            return Err(ConfigError::Validation(
                "glob maxResults must be at least 1".into(),
            ));
        }
    }
    Ok(())
}

pub fn transform_glob_config(input: GlobConfigInput) -> ConfigResult<GlobConfig> {
    validate_glob_config(&input)?;
    Ok(GlobConfig {
        workspace_dir: input.workspace_dir,
        max_results: input.max_results.unwrap_or(GLOB_MAX_RESULTS_DEFAULT),
        enable_ignore: input.enable_ignore.unwrap_or(true),
    })
}

// ── list-files ────────────────────────────────────────────────────

/// Raw list_files tool config as loaded from a config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListFilesConfigInput {
    pub workspace_dir: Option<String>,
    pub max_results: Option<u32>,
    pub enable_ignore: Option<bool>,
}

/// Validated list_files tool config with defaults applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListFilesConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_dir: Option<String>,
    pub max_results: u32,
    pub enable_ignore: bool,
}

const LIST_FILES_MAX_RESULTS_DEFAULT: u32 = 1000;

pub fn validate_list_files_config(input: &ListFilesConfigInput) -> ConfigResult<()> {
    if let Some(max_results) = input.max_results {
        if max_results < 1 {
            return Err(ConfigError::Validation(
                "list-files maxResults must be at least 1".into(),
            ));
        }
    }
    Ok(())
}

pub fn transform_list_files_config(input: ListFilesConfigInput) -> ConfigResult<ListFilesConfig> {
    validate_list_files_config(&input)?;
    Ok(ListFilesConfig {
        workspace_dir: input.workspace_dir,
        max_results: input.max_results.unwrap_or(LIST_FILES_MAX_RESULTS_DEFAULT),
        enable_ignore: input.enable_ignore.unwrap_or(true),
    })
}

// ── read-file ─────────────────────────────────────────────────────

/// Raw read_file tool config as loaded from a config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReadFileConfigInput {
    pub workspace_dir: Option<String>,
    pub max_file_size: Option<u64>,
    pub max_chars: Option<u64>,
    pub max_lines: Option<u64>,
    pub enable_ignore: Option<bool>,
    pub enable_protect: Option<bool>,
    pub model_id: Option<String>,
}

/// Validated read_file tool config with defaults applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadFileConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_dir: Option<String>,
    pub max_file_size: u64,
    pub max_chars: u64,
    pub max_lines: u64,
    pub enable_ignore: bool,
    pub enable_protect: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

const READ_FILE_MAX_FILE_SIZE_DEFAULT: u64 = 500_000; // 500KB
const READ_FILE_MAX_CHARS_DEFAULT: u64 = 200_000; // 200K chars
const READ_FILE_MAX_LINES_DEFAULT: u64 = 2000;
const READ_FILE_ABSOLUTE_MAX_FILE_SIZE: u64 = 100 * 1024 * 1024; // 100MB

pub fn validate_read_file_config(input: &ReadFileConfigInput) -> ConfigResult<()> {
    if let Some(max_file_size) = input.max_file_size {
        if max_file_size > READ_FILE_ABSOLUTE_MAX_FILE_SIZE {
            return Err(ConfigError::Validation(
                "read-file maxFileSize exceeds the maximum allowed value (100MB)".into(),
            ));
        }
    }
    if let Some(max_chars) = input.max_chars {
        if max_chars > READ_FILE_ABSOLUTE_MAX_FILE_SIZE {
            return Err(ConfigError::Validation(
                "read-file maxChars exceeds the maximum allowed value".into(),
            ));
        }
    }
    if let Some(max_lines) = input.max_lines {
        if max_lines < 1 {
            return Err(ConfigError::Validation(
                "read-file maxLines must be at least 1".into(),
            ));
        }
    }
    Ok(())
}

pub fn transform_read_file_config(input: ReadFileConfigInput) -> ConfigResult<ReadFileConfig> {
    validate_read_file_config(&input)?;
    Ok(ReadFileConfig {
        workspace_dir: input.workspace_dir,
        max_file_size: input
            .max_file_size
            .unwrap_or(READ_FILE_MAX_FILE_SIZE_DEFAULT),
        max_chars: input.max_chars.unwrap_or(READ_FILE_MAX_CHARS_DEFAULT),
        max_lines: input.max_lines.unwrap_or(READ_FILE_MAX_LINES_DEFAULT),
        enable_ignore: input.enable_ignore.unwrap_or(false),
        enable_protect: input.enable_protect.unwrap_or(false),
        model_id: input.model_id,
    })
}

// ── shell ───────────────────────────────────────────────────────────
//
// Host-level shell defaults backing `ShellToolConfig` overrides
// (`allowed/denied/read/write_commands`, workspace dir, timeout). All fields
// are optional: `None` inherits (profile or built-in), `Some([])` explicitly
// clears that side so the checkpoint classifier sees an empty list instead
// of the built-in fallback.

/// Raw shell tool config as loaded from a config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellToolConfigInput {
    pub workspace_dir: Option<String>,
    pub max_timeout_ms: Option<u64>,
    pub allowed_commands: Option<Vec<String>>,
    pub denied_commands: Option<Vec<String>>,
    pub read_commands: Option<Vec<String>>,
    pub write_commands: Option<Vec<String>>,
    pub manual_gate_enabled: Option<bool>,
}

/// Validated shell tool config with no applied defaults (inheritance is
/// resolved by the runtime mapping `ShellToolConfig > profile > built-in`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShellToolConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_commands: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manual_gate_enabled: Option<bool>,
}

pub fn validate_shell_tool_config(input: &ShellToolConfigInput) -> ConfigResult<()> {
    if let Some(timeout) = input.max_timeout_ms {
        if timeout < 1 {
            return Err(ConfigError::Validation(
                "shell max_timeout_ms must be at least 1".into(),
            ));
        }
    }
    Ok(())
}

pub fn transform_shell_tool_config(input: ShellToolConfigInput) -> ConfigResult<ShellToolConfig> {
    validate_shell_tool_config(&input)?;
    Ok(ShellToolConfig {
        workspace_dir: input.workspace_dir,
        max_timeout_ms: input.max_timeout_ms,
        allowed_commands: input.allowed_commands,
        denied_commands: input.denied_commands,
        read_commands: input.read_commands,
        write_commands: input.write_commands,
        manual_gate_enabled: input.manual_gate_enabled,
    })
}

// ── code-context ────────────────────────────────────────────────

/// Raw code-context service config as loaded from a config file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeContextConfigInput {
    pub enabled: Option<bool>,
    pub timeout_ms: Option<u64>,
    pub transport_mode: Option<String>,
    pub base_url: Option<String>,
    pub managed_binary: Option<String>,
    /// Which store entry provides the managed binary and how it resolves.
    #[serde(flatten)]
    pub component_keys: ComponentKeysInput,
    pub managed_port: Option<u16>,
    pub managed_startup_timeout_ms: Option<u64>,
    pub managed_max_restarts: Option<u32>,
    pub fold_min_tokens: Option<usize>,
    pub fold_max_tokens: Option<usize>,
    pub fold_max_items: Option<usize>,
    pub fold_max_retries: Option<u32>,
    pub fold_total_budget_ms: Option<u64>,
    pub default_project_id: Option<i64>,
    pub default_limit: Option<usize>,
    pub max_results: Option<usize>,
    /// Who resolves and indexes the workspace project (`managed` | `external`).
    /// Absent derives from the transport mode.
    pub supply_mode: Option<String>,
    pub managed_watch: Option<bool>,
    pub watch_timeout_ms: Option<u64>,
    /// Environment variable holding the bearer token. Declarations carry no
    /// secrets, matching the LLM auth convention.
    pub auth_token_env: Option<String>,
    pub managed_log_level: Option<String>,
}

fn parse_supply_mode(
    raw: Option<&str>,
    transport: wf_integration::TransportMode,
) -> ConfigResult<wf_integration::IndexSupplyMode> {
    use wf_integration::{IndexSupplyMode, TransportMode};
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        None | Some("") => Ok(match transport {
            TransportMode::Managed => IndexSupplyMode::Managed,
            TransportMode::External => IndexSupplyMode::External,
        }),
        Some("managed") => Ok(IndexSupplyMode::Managed),
        Some("external") => Ok(IndexSupplyMode::External),
        Some(other) => Err(ConfigError::Validation(format!(
            "code-context supplyMode must be 'managed' or 'external', got '{other}'"
        ))),
    }
}

fn parse_transport_mode(raw: Option<&str>) -> ConfigResult<wf_integration::TransportMode> {
    use wf_integration::TransportMode;
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        None | Some("") | Some("external") => Ok(TransportMode::External),
        Some("managed") => Ok(TransportMode::Managed),
        Some(other) => Err(ConfigError::Validation(format!(
            "code-context transportMode must be 'external' or 'managed', got '{other}'"
        ))),
    }
}

/// Raw component keys shared by every section that spawns an external
/// binary. Embedded flat so the `tools.toml` layout keeps the four plain
/// keys (`component`, `component_version`, `require_component`,
/// `auto_install`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComponentKeysInput {
    /// Component store id providing the binary.
    pub component: Option<String>,
    /// Version pinned for the binary; absent follows the store.
    pub component_version: Option<String>,
    /// Refuse the bare-name fallback.
    pub require_component: Option<bool>,
    /// Fetch the release at startup when the component is missing.
    pub auto_install: Option<bool>,
}

/// Component keys shared by every integrating section. A blank component id
/// disables the store, which is the documented way to keep resolving by bare
/// name; every other component key then has nothing to attach to.
fn validate_component_keys(
    section: &str,
    component: Option<&str>,
    version: Option<&str>,
    require: Option<bool>,
    auto_install: Option<bool>,
) -> ConfigResult<()> {
    wf_integration::component::validate_component_fields(
        section,
        component,
        version,
        require,
        auto_install,
    )
    .map_err(ConfigError::Validation)
}

pub fn validate_code_context_config(input: &CodeContextConfigInput) -> ConfigResult<()> {
    use wf_integration::TransportMode;
    let enabled = input.enabled.unwrap_or(false);
    let mode = parse_transport_mode(input.transport_mode.as_deref())?;
    validate_component_keys(
        "code-context",
        input.component_keys.component.as_deref(),
        input.component_keys.component_version.as_deref(),
        input.component_keys.require_component,
        input.component_keys.auto_install,
    )?;
    if enabled {
        match mode {
            TransportMode::External => {
                if input
                    .base_url
                    .as_deref()
                    .is_none_or(|url| url.trim().is_empty())
                {
                    return Err(ConfigError::Validation(
                        "code-context baseUrl is required when the service is enabled with external transport".into(),
                    ));
                }
            }
            TransportMode::Managed => {
                if input
                    .managed_binary
                    .as_deref()
                    .is_some_and(|binary| binary.trim().is_empty())
                {
                    return Err(ConfigError::Validation(
                        "code-context managedBinary must not be blank".into(),
                    ));
                }
            }
        }
    }
    if let Some(url) = input.base_url.as_deref() {
        let trimmed = url.trim();
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            return Err(ConfigError::Validation(
                "code-context baseUrl must start with http:// or https://".into(),
            ));
        }
    }
    if let Some(timeout_ms) = input.timeout_ms {
        if timeout_ms < 1 {
            return Err(ConfigError::Validation(
                "code-context timeoutMs must be at least 1".into(),
            ));
        }
    }
    if input.fold_max_tokens.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context foldMaxTokens must be at least 1".into(),
        ));
    }
    if input.fold_max_items.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context foldMaxItems must be at least 1".into(),
        ));
    }
    if input.fold_max_retries.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context foldMaxRetries must be at least 1".into(),
        ));
    }
    if input.fold_total_budget_ms.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context foldTotalBudgetMs must be at least 1".into(),
        ));
    }
    if input.default_limit.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context defaultLimit must be at least 1".into(),
        ));
    }
    if input.max_results.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context maxResults must be at least 1".into(),
        ));
    }
    if input.watch_timeout_ms.is_some_and(|v| v < 1) {
        return Err(ConfigError::Validation(
            "code-context watchTimeoutMs must be at least 1".into(),
        ));
    }
    if input
        .auth_token_env
        .as_deref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return Err(ConfigError::Validation(
            "code-context authTokenEnv must not be blank".into(),
        ));
    }
    Ok(())
}

pub fn transform_code_context_config(
    input: CodeContextConfigInput,
) -> ConfigResult<wf_integration::CodeContextConfig> {
    use wf_integration::CodeContextConfig as Validated;

    validate_code_context_config(&input)?;
    let defaults = Validated::default();
    let transport_mode = parse_transport_mode(input.transport_mode.as_deref())?;
    Ok(Validated {
        enabled: input.enabled.unwrap_or(false),
        transport: wf_integration::ServiceTransport {
            timeout_ms: input.timeout_ms.unwrap_or(defaults.transport.timeout_ms),
            transport_mode,
            base_url: input.base_url.and_then(|url| {
                let trimmed = url.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }),
            managed_binary: input
                .managed_binary
                .and_then(|binary| {
                    let trimmed = binary.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                })
                .unwrap_or(defaults.transport.managed_binary),
            component: wf_integration::ComponentSpec::from_options(
                input.component_keys.component,
                input.component_keys.component_version,
                input.component_keys.require_component,
                input.component_keys.auto_install,
                &defaults.transport.component.id,
            ),
            managed_port: input
                .managed_port
                .unwrap_or(defaults.transport.managed_port),
            managed_startup_timeout_ms: input
                .managed_startup_timeout_ms
                .unwrap_or(defaults.transport.managed_startup_timeout_ms),
            managed_max_restarts: input
                .managed_max_restarts
                .unwrap_or(defaults.transport.managed_max_restarts),
            auth_token_env: input.auth_token_env.and_then(|name| {
                let trimmed = name.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }),
            managed_log_level: input
                .managed_log_level
                .and_then(|level| {
                    let trimmed = level.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                })
                .unwrap_or(defaults.transport.managed_log_level),
        },
        fold: wf_integration::FoldPolicy {
            min_tokens: input.fold_min_tokens.unwrap_or(defaults.fold.min_tokens),
            max_tokens: input.fold_max_tokens.unwrap_or(defaults.fold.max_tokens),
            max_items: input.fold_max_items.unwrap_or(defaults.fold.max_items),
            max_retries: input.fold_max_retries.unwrap_or(defaults.fold.max_retries),
            total_budget_ms: input
                .fold_total_budget_ms
                .unwrap_or(defaults.fold.total_budget_ms),
        },
        retrieval: wf_integration::RetrievalPolicy {
            default_project_id: input.default_project_id,
            default_limit: input
                .default_limit
                .unwrap_or(defaults.retrieval.default_limit),
            max_results: input.max_results.unwrap_or(defaults.retrieval.max_results),
        },
        project: wf_integration::ProjectPolicy {
            supply: parse_supply_mode(input.supply_mode.as_deref(), transport_mode)?,
            managed_watch: input
                .managed_watch
                .unwrap_or(defaults.project.managed_watch),
            watch_timeout_ms: input
                .watch_timeout_ms
                .unwrap_or(defaults.project.watch_timeout_ms),
        },
    })
}

// ── remote-tool ───────────────────────────────────────────────────

/// Raw MCP section as loaded from `tools.toml` (`[remote_tool.mcp]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RemoteToolMcpConfigInput {
    pub enabled: Option<bool>,
    pub transport: Option<String>,
    pub profile: Option<String>,
    pub allow_tools: Option<Vec<String>>,
    pub server_name: Option<String>,
    pub url: Option<String>,
    pub startup_timeout_ms: Option<u64>,
}

/// Raw remote-tool config as loaded from `tools.toml` (`[remote_tool]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RemoteToolConfigInput {
    pub enabled: Option<bool>,
    pub binary: Option<String>,
    /// Which store entry provides the CLI and how it resolves.
    #[serde(flatten)]
    pub component_keys: ComponentKeysInput,
    pub default_connection: Option<String>,
    pub allowed_connections: Option<Vec<String>>,
    pub timeout_ms: Option<u64>,
    pub config_path: Option<String>,
    pub max_output_bytes: Option<u64>,
    pub no_cache: Option<bool>,
    pub proxy_enabled: Option<bool>,
    pub proxy_remote_root: Option<String>,
    pub proxy_except: Option<Vec<String>>,
    pub readonly_tools: Option<Vec<String>>,
    pub refresh_interval_secs: Option<u64>,
    pub mcp: Option<RemoteToolMcpConfigInput>,
}

pub fn validate_remote_tool_config(input: &RemoteToolConfigInput) -> ConfigResult<()> {
    validate_component_keys(
        "remote-tool",
        input.component_keys.component.as_deref(),
        input.component_keys.component_version.as_deref(),
        input.component_keys.require_component,
        input.component_keys.auto_install,
    )?;
    if let Some(binary) = input.binary.as_deref() {
        if binary.trim().is_empty() {
            return Err(ConfigError::Validation(
                "remote-tool binary must not be blank".into(),
            ));
        }
    }
    if input.timeout_ms.is_some_and(|timeout| timeout < 1) {
        return Err(ConfigError::Validation(
            "remote-tool timeoutMs must be at least 1".into(),
        ));
    }
    if input.max_output_bytes.is_some_and(|budget| budget < 1) {
        return Err(ConfigError::Validation(
            "remote-tool maxOutputBytes must be at least 1".into(),
        ));
    }
    if input
        .proxy_remote_root
        .as_deref()
        .is_some_and(|root| root.trim().is_empty())
    {
        return Err(ConfigError::Validation(
            "remote-tool proxyRemoteRoot must not be blank".into(),
        ));
    }
    if input.proxy_enabled == Some(true) && input.enabled == Some(false) {
        return Err(ConfigError::Validation(
            "remote-tool proxy requires the remote backend to be enabled".into(),
        ));
    }
    if input.proxy_enabled == Some(true)
        && input
            .proxy_remote_root
            .as_deref()
            .is_none_or(|root| root.trim().is_empty())
    {
        return Err(ConfigError::Validation(
            "remote-tool proxy requires proxyRemoteRoot; refusing passthrough".into(),
        ));
    }
    if input
        .allowed_connections
        .as_deref()
        .is_some_and(|names| names.iter().any(|name| name.trim().is_empty()))
    {
        return Err(ConfigError::Validation(
            "remote-tool allowedConnections must not contain blanks".into(),
        ));
    }
    if input
        .proxy_except
        .as_deref()
        .is_some_and(|names| names.iter().any(|name| name.trim().is_empty()))
    {
        return Err(ConfigError::Validation(
            "remote-tool proxyExcept must not contain blanks".into(),
        ));
    }
    if input
        .readonly_tools
        .as_deref()
        .is_some_and(|names| names.iter().any(|name| name.trim().is_empty()))
    {
        return Err(ConfigError::Validation(
            "remote-tool readonlyTools must not contain blanks".into(),
        ));
    }
    if input.refresh_interval_secs.is_some_and(|secs| secs < 1) {
        return Err(ConfigError::Validation(
            "remote-tool refreshIntervalSecs must be at least 1".into(),
        ));
    }
    if let Some(mcp) = input.mcp.as_ref() {
        validate_remote_tool_mcp_config(mcp)?;
    }
    Ok(())
}

pub fn validate_remote_tool_mcp_config(input: &RemoteToolMcpConfigInput) -> ConfigResult<()> {
    if input
        .server_name
        .as_deref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return Err(ConfigError::Validation(
            "remote-tool mcp serverName must not be blank".into(),
        ));
    }
    if input.startup_timeout_ms.is_some_and(|ms| ms < 1) {
        return Err(ConfigError::Validation(
            "remote-tool mcp startupTimeoutMs must be at least 1".into(),
        ));
    }
    if input.transport.as_deref().is_some_and(|t| {
        !matches!(
            t.trim().to_ascii_lowercase().as_str(),
            "stdio" | "streamable-http" | "http"
        )
    }) {
        return Err(ConfigError::Validation(
            "remote-tool mcp transport must be stdio or streamable-http".into(),
        ));
    }
    if input.profile.as_deref().is_some_and(|p| {
        !matches!(
            p.trim().to_ascii_lowercase().as_str(),
            "full" | "readonly" | "read_only"
        )
    }) {
        return Err(ConfigError::Validation(
            "remote-tool mcp profile must be full or readonly".into(),
        ));
    }
    if input
        .allow_tools
        .as_deref()
        .is_some_and(|names| names.iter().any(|name| name.trim().is_empty()))
    {
        return Err(ConfigError::Validation(
            "remote-tool mcp allowTools must not contain blanks".into(),
        ));
    }
    if input.transport.as_deref().is_some_and(|t| {
        matches!(
            t.trim().to_ascii_lowercase().as_str(),
            "streamable-http" | "http"
        )
    }) && input.url.as_deref().is_none_or(|url| url.trim().is_empty())
    {
        return Err(ConfigError::Validation(
            "remote-tool mcp url is required for streamable-http transport".into(),
        ));
    }
    Ok(())
}

pub fn transform_remote_tool_config(
    input: RemoteToolConfigInput,
) -> ConfigResult<wf_integration::RemoteToolConfig> {
    validate_remote_tool_config(&input)?;
    let defaults = wf_integration::RemoteToolConfig::default();
    let blank_to_none = |value: Option<String>| {
        value.and_then(|text| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
    };
    let config = wf_integration::RemoteToolConfig {
        enabled: input.enabled.unwrap_or(false),
        binary: blank_to_none(input.binary).unwrap_or(defaults.binary),
        component: wf_integration::ComponentSpec::from_options(
            input.component_keys.component,
            input.component_keys.component_version,
            input.component_keys.require_component,
            input.component_keys.auto_install,
            &defaults.component.id,
        ),
        default_connection: blank_to_none(input.default_connection),
        allowed_connections: input
            .allowed_connections
            .map(|names| {
                names
                    .into_iter()
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|names| !names.is_empty()),
        timeout_ms: input.timeout_ms.unwrap_or(defaults.timeout_ms),
        config_path: blank_to_none(input.config_path),
        max_output_bytes: input.max_output_bytes.unwrap_or(defaults.max_output_bytes),
        no_cache: input.no_cache.unwrap_or(false),
        proxy_enabled: input.proxy_enabled.unwrap_or(false),
        proxy_remote_root: blank_to_none(input.proxy_remote_root),
        proxy_except: input
            .proxy_except
            .unwrap_or_default()
            .into_iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect(),
        readonly_tools: input
            .readonly_tools
            .unwrap_or_default()
            .into_iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect(),
        refresh_interval_secs: input.refresh_interval_secs,
        mcp: input
            .mcp
            .map(transform_remote_tool_mcp_config)
            .transpose()?,
    };
    config.validate().map_err(ConfigError::Validation)?;
    Ok(config)
}

pub fn transform_remote_tool_mcp_config(
    input: RemoteToolMcpConfigInput,
) -> ConfigResult<wf_integration::RemoteToolMcpConfig> {
    validate_remote_tool_mcp_config(&input)?;
    let defaults = wf_integration::RemoteToolMcpConfig::default();
    let transport = match input
        .transport
        .as_deref()
        .map(|t| t.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("streamable-http") | Some("http") => {
            wf_integration::RemoteToolMcpTransport::StreamableHttp
        }
        _ => wf_integration::RemoteToolMcpTransport::Stdio,
    };
    let profile = match input
        .profile
        .as_deref()
        .map(|p| p.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("full") => wf_integration::RemoteToolMcpProfile::Full,
        _ => wf_integration::RemoteToolMcpProfile::ReadOnly,
    };
    let blank_to_none = |value: Option<String>| {
        value.and_then(|text| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
    };
    let config = wf_integration::RemoteToolMcpConfig {
        enabled: input.enabled.unwrap_or(false),
        transport,
        profile,
        allow_tools: input
            .allow_tools
            .map(|names| {
                names
                    .into_iter()
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|names| !names.is_empty()),
        server_name: blank_to_none(input.server_name).unwrap_or(defaults.server_name),
        url: blank_to_none(input.url),
        startup_timeout_ms: input
            .startup_timeout_ms
            .unwrap_or(defaults.startup_timeout_ms),
    };
    config.validate().map_err(ConfigError::Validation)?;
    Ok(config)
}

// ── computer ──────────────────────────────────────────────────────

/// Raw computer-use config as loaded from `tools.toml` (`[computer]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComputerConfigInput {
    pub enabled: Option<bool>,
    pub required: Option<bool>,
    /// Transport: `desktop` spawns the driver, `container` connects to a URL.
    pub backend: Option<String>,
    pub binary: Option<String>,
    /// Which store entry provides the driver and how it resolves.
    #[serde(flatten)]
    pub component_keys: ComponentKeysInput,
    /// MCP `/mcp` endpoint for the container backend.
    pub url: Option<String>,
    pub token_env: Option<String>,
    pub token_file: Option<String>,
    pub server_name: Option<String>,
    pub policy_file: Option<String>,
    pub permission_mode: Option<String>,
    pub allow_unrestricted: Option<bool>,
    pub text_only: Option<String>,
    /// Opt in to driver telemetry. Absent keeps the framework default (off).
    pub telemetry: Option<bool>,
    /// How often a gated call asks for consent: per_call / per_target / per_execution.
    pub grant_scope: Option<String>,
    /// Reveals tools the exposure table hides. NOT a whitelist: deny wins and
    /// a tool absent from this list is still exposed by the table.
    pub reveal_tools: Option<Vec<String>>,
    pub deny_tools: Option<Vec<String>>,
    pub session_idle_renewal_ms: Option<u64>,
    pub call_timeout_ms: Option<u64>,
    pub startup_timeout_ms: Option<u64>,
    /// Route-only HTTP proxy for the container transport.
    pub proxy: Option<String>,
    /// Hosts bypassing `proxy`.
    pub no_proxy: Option<Vec<String>>,
    /// Optional assembly-time cost budget in tokens; warn only.
    pub cost_budget_tokens: Option<u64>,
}

fn parse_computer_backend(value: Option<&str>) -> Option<wf_integration::ComputerBackend> {
    match value.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
        Some("desktop") | Some("local") => Some(wf_integration::ComputerBackend::Desktop),
        Some("container") | Some("remote") | Some("http") => {
            Some(wf_integration::ComputerBackend::Container)
        }
        _ => None,
    }
}

fn parse_computer_permission_mode(
    value: Option<&str>,
) -> Option<wf_integration::ComputerPermissionMode> {
    match value.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
        Some("standard") => Some(wf_integration::ComputerPermissionMode::Standard),
        Some("bounded") | Some("autonomous") => {
            Some(wf_integration::ComputerPermissionMode::Bounded)
        }
        _ => None,
    }
}

fn parse_computer_grant_scope(value: Option<&str>) -> Option<wf_integration::ComputerGrantScope> {
    match value.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
        Some("per_call") | Some("percall") => Some(wf_integration::ComputerGrantScope::PerCall),
        Some("per_target") | Some("pertarget") => {
            Some(wf_integration::ComputerGrantScope::PerTarget)
        }
        Some("per_execution") | Some("perexecution") => {
            Some(wf_integration::ComputerGrantScope::PerExecution)
        }
        _ => None,
    }
}

fn parse_computer_text_mode(value: Option<&str>) -> Option<wf_integration::ComputerTextMode> {
    match value.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
        Some("auto") => Some(wf_integration::ComputerTextMode::Auto),
        Some("always") => Some(wf_integration::ComputerTextMode::Always),
        Some("never") => Some(wf_integration::ComputerTextMode::Never),
        _ => None,
    }
}

pub fn validate_computer_config(input: &ComputerConfigInput) -> ConfigResult<()> {
    validate_component_keys(
        "computer",
        input.component_keys.component.as_deref(),
        input.component_keys.component_version.as_deref(),
        input.component_keys.require_component,
        input.component_keys.auto_install,
    )?;
    if input.backend.is_some() && parse_computer_backend(input.backend.as_deref()).is_none() {
        return Err(ConfigError::Validation(
            "computer backend must be desktop or container".into(),
        ));
    }
    if input.permission_mode.is_some()
        && parse_computer_permission_mode(input.permission_mode.as_deref()).is_none()
    {
        return Err(ConfigError::Validation(
            "computer permissionMode must be standard or bounded".into(),
        ));
    }
    if input
        .grant_scope
        .as_deref()
        .is_some_and(|value| parse_computer_grant_scope(Some(value)).is_none())
    {
        return Err(ConfigError::Validation(
            "computer grantScope must be per_call, per_target or per_execution".into(),
        ));
    }
    if input.text_only.is_some() && parse_computer_text_mode(input.text_only.as_deref()).is_none() {
        return Err(ConfigError::Validation(
            "computer textOnly must be auto, always or never".into(),
        ));
    }
    // A configured token source must name something: an empty value would be
    // read at assembly time as "no auth" and fail at the backend instead.
    for (label, value) in [
        ("tokenEnv", input.token_env.as_deref()),
        ("tokenFile", input.token_file.as_deref()),
        ("policyFile", input.policy_file.as_deref()),
        ("serverName", input.server_name.as_deref()),
    ] {
        if value.is_some_and(|text| text.trim().is_empty()) {
            return Err(ConfigError::Validation(format!(
                "computer {label} must not be blank"
            )));
        }
    }
    for (label, names) in [
        ("revealTools", input.reveal_tools.as_deref()),
        ("denyTools", input.deny_tools.as_deref()),
    ] {
        if names.is_some_and(|names| names.iter().any(|name| name.trim().is_empty())) {
            return Err(ConfigError::Validation(format!(
                "computer {label} must not contain blanks"
            )));
        }
    }
    for (label, value) in [
        ("callTimeoutMs", input.call_timeout_ms),
        ("startupTimeoutMs", input.startup_timeout_ms),
        ("sessionIdleRenewalMs", input.session_idle_renewal_ms),
    ] {
        if value.is_some_and(|value| value < 1) {
            return Err(ConfigError::Validation(format!(
                "computer {label} must be at least 1"
            )));
        }
    }
    Ok(())
}

pub fn transform_computer_config(
    input: ComputerConfigInput,
) -> ConfigResult<wf_integration::ComputerConfig> {
    validate_computer_config(&input)?;
    let defaults = wf_integration::ComputerConfig::default();
    let blank_to_none = |value: Option<String>| {
        value.and_then(|text| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
    };
    let normalize = |names: Option<Vec<String>>| -> Vec<String> {
        names
            .unwrap_or_default()
            .into_iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect()
    };
    let config = wf_integration::ComputerConfig {
        enabled: input.enabled.unwrap_or(false),
        required: input.required.unwrap_or(defaults.required),
        backend: parse_computer_backend(input.backend.as_deref()).unwrap_or(defaults.backend),
        binary: blank_to_none(input.binary).unwrap_or(defaults.binary),
        component: wf_integration::ComponentSpec::from_options(
            input.component_keys.component,
            input.component_keys.component_version,
            input.component_keys.require_component,
            input.component_keys.auto_install,
            &defaults.component.id,
        ),
        url: blank_to_none(input.url),
        token_env: blank_to_none(input.token_env),
        token_file: blank_to_none(input.token_file),
        server_name: blank_to_none(input.server_name).unwrap_or(defaults.server_name),
        policy_file: blank_to_none(input.policy_file),
        permission_mode: parse_computer_permission_mode(input.permission_mode.as_deref())
            .unwrap_or(defaults.permission_mode),
        allow_unrestricted: input
            .allow_unrestricted
            .unwrap_or(defaults.allow_unrestricted),
        text_only: parse_computer_text_mode(input.text_only.as_deref())
            .unwrap_or(defaults.text_only),
        telemetry: input.telemetry.unwrap_or(defaults.telemetry),
        grant_scope: parse_computer_grant_scope(input.grant_scope.as_deref())
            .unwrap_or(defaults.grant_scope),
        reveal_tools: normalize(input.reveal_tools),
        deny_tools: normalize(input.deny_tools),
        session_idle_renewal_ms: input
            .session_idle_renewal_ms
            .unwrap_or(defaults.session_idle_renewal_ms),
        call_timeout_ms: input.call_timeout_ms.unwrap_or(defaults.call_timeout_ms),
        startup_timeout_ms: input
            .startup_timeout_ms
            .unwrap_or(defaults.startup_timeout_ms),
        proxy: blank_to_none(input.proxy),
        no_proxy: input.no_proxy.map(|hosts| {
            hosts
                .into_iter()
                .map(|host| host.trim().to_string())
                .filter(|host| !host.is_empty())
                .collect()
        }),
        cost_budget_tokens: input.cost_budget_tokens,
    };
    config.validate().map_err(ConfigError::Validation)?;
    Ok(config)
}

// ── browser ───────────────────────────────────────────────────────

/// Raw browser-use config as loaded from `tools.toml` (`[browser]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BrowserConfigInput {
    pub enabled: Option<bool>,
    pub required: Option<bool>,
    pub binary: Option<String>,
    /// Which store entry provides the executable and how it resolves.
    #[serde(flatten)]
    pub component_keys: ComponentKeysInput,
    /// Named browser service for `--ego-server-name`. Absent uses the
    /// default service.
    pub server_name: Option<String>,
    /// How often a gated browser call asks for consent: per_call (default)
    /// or per_execution.
    pub grant_scope: Option<String>,
    pub call_timeout_ms: Option<u64>,
    pub startup_timeout_ms: Option<u64>,
    pub script_max_chars: Option<usize>,
    pub stdout_max_chars: Option<usize>,
}

fn parse_browser_grant_scope(value: Option<&str>) -> Option<wf_integration::BrowserGrantScope> {
    match value.map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
        Some("per_call") | Some("percall") => Some(wf_integration::BrowserGrantScope::PerCall),
        Some("per_execution") | Some("perexecution") => {
            Some(wf_integration::BrowserGrantScope::PerExecution)
        }
        _ => None,
    }
}

pub fn validate_browser_config(input: &BrowserConfigInput) -> ConfigResult<()> {
    validate_component_keys(
        "browser",
        input.component_keys.component.as_deref(),
        input.component_keys.component_version.as_deref(),
        input.component_keys.require_component,
        input.component_keys.auto_install,
    )?;
    if input.grant_scope.is_some()
        && parse_browser_grant_scope(input.grant_scope.as_deref()).is_none()
    {
        return Err(ConfigError::Validation(
            "browser grantScope must be per_call or per_execution".into(),
        ));
    }
    for (label, value) in [
        ("binary", input.binary.as_deref()),
        ("serverName", input.server_name.as_deref()),
    ] {
        if value.is_some_and(|text| text.trim().is_empty()) {
            return Err(ConfigError::Validation(format!(
                "browser {label} must not be blank"
            )));
        }
    }
    for (label, value) in [
        (
            "callTimeoutMs",
            input.call_timeout_ms.map(|value| value as usize),
        ),
        (
            "startupTimeoutMs",
            input.startup_timeout_ms.map(|value| value as usize),
        ),
        ("scriptMaxChars", input.script_max_chars),
        ("stdoutMaxChars", input.stdout_max_chars),
    ] {
        if value.is_some_and(|value| value < 1) {
            return Err(ConfigError::Validation(format!(
                "browser {label} must be at least 1"
            )));
        }
    }
    Ok(())
}

pub fn transform_browser_config(
    input: BrowserConfigInput,
) -> ConfigResult<wf_integration::BrowserConfig> {
    validate_browser_config(&input)?;
    let defaults = wf_integration::BrowserConfig::default();
    let blank_to_none = |value: Option<String>| {
        value.and_then(|text| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
    };
    let config = wf_integration::BrowserConfig {
        enabled: input.enabled.unwrap_or(false),
        required: input.required.unwrap_or(defaults.required),
        binary: blank_to_none(input.binary).unwrap_or(defaults.binary),
        component: wf_integration::ComponentSpec::from_options(
            input.component_keys.component,
            input.component_keys.component_version,
            input.component_keys.require_component,
            input.component_keys.auto_install,
            &defaults.component.id,
        ),
        server_name: blank_to_none(input.server_name),
        grant_scope: parse_browser_grant_scope(input.grant_scope.as_deref())
            .unwrap_or(defaults.grant_scope),
        call_timeout_ms: input.call_timeout_ms.unwrap_or(defaults.call_timeout_ms),
        startup_timeout_ms: input
            .startup_timeout_ms
            .unwrap_or(defaults.startup_timeout_ms),
        script_max_chars: input.script_max_chars.unwrap_or(defaults.script_max_chars),
        stdout_max_chars: input.stdout_max_chars.unwrap_or(defaults.stdout_max_chars),
    };
    config.validate().map_err(ConfigError::Validation)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_transform_applies_defaults() {
        let config = transform_glob_config(GlobConfigInput::default()).unwrap();
        assert_eq!(config.max_results, 50);
        assert!(config.enable_ignore);

        let err = transform_glob_config(GlobConfigInput {
            max_results: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
    }

    #[test]
    fn list_files_transform_applies_defaults() {
        let config = transform_list_files_config(ListFilesConfigInput::default()).unwrap();
        assert_eq!(config.max_results, 1000);
        assert!(config.enable_ignore);
    }

    #[test]
    fn read_file_validation_and_transform() {
        let config = transform_read_file_config(ReadFileConfigInput::default()).unwrap();
        assert_eq!(config.max_file_size, 500_000);
        assert_eq!(config.max_lines, 2000);
        assert!(!config.enable_ignore);

        let err = transform_read_file_config(ReadFileConfigInput {
            max_file_size: Some(READ_FILE_ABSOLUTE_MAX_FILE_SIZE + 1),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let err = transform_read_file_config(ReadFileConfigInput {
            max_lines: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
    }

    #[test]
    fn shell_transform_passes_through_lists_and_validates_timeout() {
        let config = transform_shell_tool_config(ShellToolConfigInput {
            read_commands: Some(vec!["ls".to_string()]),
            write_commands: Some(vec![]),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(config.read_commands, Some(vec!["ls".to_string()]));
        assert_eq!(config.write_commands, Some(vec![]));

        let err = transform_shell_tool_config(ShellToolConfigInput {
            max_timeout_ms: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
    }

    #[test]
    fn code_context_transform_applies_defaults_and_validates() {
        let config = transform_code_context_config(CodeContextConfigInput::default()).unwrap();
        assert!(!config.enabled);
        assert_eq!(config.transport.timeout_ms, 60_000);
        assert_eq!(config.fold.max_tokens, 2000);
        assert_eq!(config.fold.min_tokens, 800);
        assert_eq!(config.transport.managed_max_restarts, 3);
        assert_eq!(config.fold.total_budget_ms, 60_000);
        assert!(!config.enabled);

        let err = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
        let err = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            base_url: Some("ftp://host".into()),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let err = transform_code_context_config(CodeContextConfigInput {
            transport_mode: Some("sidecar".into()),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let config = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            base_url: Some("http://localhost:9000/".into()),
            fold_total_budget_ms: Some(5_000),
            ..Default::default()
        })
        .unwrap();
        assert!(config.enabled);
        assert_eq!(
            config.transport.normalized_base_url().as_deref(),
            Some("http://localhost:9000")
        );
        assert_eq!(config.fold.total_budget_ms, 5_000);

        let config = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            transport_mode: Some("managed".into()),
            managed_max_restarts: Some(1),
            ..Default::default()
        })
        .unwrap();
        assert!(config.enabled);
        assert!(config.transport.normalized_base_url().is_none());
        assert_eq!(config.transport.managed_max_restarts, 1);
        // Supply mode follows the transport mode unless declared.
        assert_eq!(
            config.project.supply,
            wf_integration::IndexSupplyMode::Managed
        );

        let declared = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            base_url: Some("http://localhost:9000".into()),
            supply_mode: Some("managed".into()),
            managed_watch: Some(false),
            auth_token_env: Some(" CCE_TOKEN ".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            declared.project.supply,
            wf_integration::IndexSupplyMode::Managed
        );
        assert!(!declared.project.managed_watch);
        assert_eq!(
            declared.transport.auth_token_env.as_deref(),
            Some("CCE_TOKEN")
        );

        let err = transform_code_context_config(CodeContextConfigInput {
            supply_mode: Some("neither".into()),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let err = transform_code_context_config(CodeContextConfigInput {
            fold_total_budget_ms: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));
    }

    #[test]
    fn remote_tool_transform_applies_defaults_and_validates() {
        let config = transform_remote_tool_config(RemoteToolConfigInput::default()).unwrap();
        assert!(!config.enabled);
        assert!(!config.proxy_enabled);
        assert_eq!(config.binary, "ssh-wrapper");
        assert_eq!(
            config.timeout_ms,
            wf_integration::RemoteToolConfig::default().timeout_ms
        );

        let config = transform_remote_tool_config(RemoteToolConfigInput {
            enabled: Some(true),
            binary: Some(" /usr/bin/ssh-wrapper ".into()),
            default_connection: Some("box".into()),
            proxy_enabled: Some(true),
            proxy_remote_root: Some("/srv/app".into()),
            ..Default::default()
        })
        .unwrap();
        assert!(config.enabled && config.proxy_enabled);
        assert_eq!(config.binary, "/usr/bin/ssh-wrapper");
        assert_eq!(config.default_connection.as_deref(), Some("box"));
        assert_eq!(config.proxy_remote_root.as_deref(), Some("/srv/app"));

        let err = transform_remote_tool_config(RemoteToolConfigInput {
            timeout_ms: Some(0),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let err = transform_remote_tool_config(RemoteToolConfigInput {
            proxy_enabled: Some(true),
            enabled: Some(false),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let err = transform_remote_tool_config(RemoteToolConfigInput {
            enabled: Some(true),
            proxy_enabled: Some(true),
            ..Default::default()
        })
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)));

        let config = transform_remote_tool_config(RemoteToolConfigInput {
            enabled: Some(true),
            default_connection: Some("box".into()),
            allowed_connections: Some(vec!["box".into(), "lab".into()]),
            proxy_enabled: Some(true),
            proxy_remote_root: Some("/srv/app".into()),
            proxy_except: Some(vec!["execute_in_session".into()]),
            refresh_interval_secs: Some(60),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            config.connection_allowlist(),
            Some(vec!["box".to_string(), "lab".to_string()])
        );
        assert!(config.proxy_excluded("execute_in_session"));
        assert_eq!(config.refresh_interval_secs, Some(60));
    }

    #[test]
    fn component_keys_are_validated_for_both_sections() {
        let config = transform_code_context_config(CodeContextConfigInput::default()).unwrap();
        assert_eq!(config.transport.component.id, "code-context");
        assert_eq!(config.transport.managed_binary, "cce");
        assert!(!config.transport.component.require_store);
        assert!(!config.transport.component.auto_install);

        let pinned = transform_code_context_config(CodeContextConfigInput {
            enabled: Some(true),
            transport_mode: Some("managed".into()),
            component_keys: ComponentKeysInput {
                component_version: Some("0.1.0".into()),
                require_component: Some(true),
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(pinned.transport.component.version.as_deref(), Some("0.1.0"));
        assert!(pinned.transport.component.require_store);
        assert!(pinned.transport.component.auto_install);
        assert_eq!(
            pinned.transport.component_request().version.as_deref(),
            Some("0.1.0")
        );

        let cases = [
            CodeContextConfigInput {
                component_keys: ComponentKeysInput {
                    component: Some("  ".into()),
                    require_component: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            CodeContextConfigInput {
                component_keys: ComponentKeysInput {
                    auto_install: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            CodeContextConfigInput {
                component_keys: ComponentKeysInput {
                    component_version: Some("   ".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
            CodeContextConfigInput {
                component_keys: ComponentKeysInput {
                    component: Some("../escape".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];
        for input in cases {
            assert!(
                transform_code_context_config(input).is_err(),
                "component keys must not accept an unusable combination"
            );
        }

        let remote = transform_remote_tool_config(RemoteToolConfigInput::default()).unwrap();
        assert_eq!(remote.component.id, "ssh-wrapper");
        assert!(transform_remote_tool_config(RemoteToolConfigInput {
            component_keys: ComponentKeysInput {
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn desktop_and_browser_forward_auto_install() {
        let computer = transform_computer_config(ComputerConfigInput {
            component_keys: ComponentKeysInput {
                component_version: Some("0.73.7".into()),
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert!(computer.component.auto_install);
        assert_eq!(
            computer.component_request().version.as_deref(),
            Some("0.73.7")
        );
        assert!(transform_computer_config(ComputerConfigInput {
            component_keys: ComponentKeysInput {
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .is_err());

        let browser = transform_browser_config(BrowserConfigInput {
            component_keys: ComponentKeysInput {
                component_version: Some("0.6.4.33".into()),
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert!(browser.component.auto_install);
        assert_eq!(
            browser.component_request().version.as_deref(),
            Some("0.6.4.33")
        );
        assert!(transform_browser_config(BrowserConfigInput {
            component_keys: ComponentKeysInput {
                auto_install: Some(true),
                ..Default::default()
            },
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn remote_tool_mcp_section_transforms_and_validates() {
        let config = transform_remote_tool_config(RemoteToolConfigInput {
            enabled: Some(true),
            mcp: Some(RemoteToolMcpConfigInput {
                enabled: Some(true),
                transport: Some("stdio".into()),
                profile: Some("full".into()),
                allow_tools: Some(vec!["exec".into()]),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
        let mcp = config.mcp.expect("mcp section kept");
        assert!(mcp.enabled);
        assert_eq!(mcp.profile, wf_integration::RemoteToolMcpProfile::Full);
        assert!(mcp.validate().is_ok());

        assert!(transform_remote_tool_config(RemoteToolConfigInput {
            mcp: Some(RemoteToolMcpConfigInput {
                transport: Some("carrier-pigeon".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .is_err());
        assert!(transform_remote_tool_config(RemoteToolConfigInput {
            mcp: Some(RemoteToolMcpConfigInput {
                transport: Some("streamable-http".into()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn computer_transform_applies_defaults_and_validates() {
        let config = transform_computer_config(ComputerConfigInput::default()).unwrap();
        assert!(!config.enabled);
        assert!(config.required);
        assert_eq!(config.backend, wf_integration::ComputerBackend::Desktop);
        assert_eq!(config.server_name, "computer");
        assert_eq!(config.component.id, "cua-driver");
        assert!(!config.component.auto_install);

        assert!(transform_computer_config(ComputerConfigInput {
            backend: Some("carrier-pigeon".into()),
            ..Default::default()
        })
        .is_err());
        assert!(transform_computer_config(ComputerConfigInput {
            permission_mode: Some("unrestricted".into()),
            ..Default::default()
        })
        .is_err());
        assert!(transform_computer_config(ComputerConfigInput {
            text_only: Some("sometimes".into()),
            ..Default::default()
        })
        .is_err());
        assert!(transform_computer_config(ComputerConfigInput {
            call_timeout_ms: Some(0),
            ..Default::default()
        })
        .is_err());
        assert!(transform_computer_config(ComputerConfigInput {
            token_env: Some("  ".into()),
            ..Default::default()
        })
        .is_err());
    }

    #[test]
    fn browser_transform_applies_defaults_and_validates() {
        let config = transform_browser_config(BrowserConfigInput::default()).unwrap();
        assert!(!config.enabled);
        assert!(config.required);
        assert_eq!(config.binary, "ego-browser");
        assert_eq!(config.component.id, "ego-browser");
        assert!(!config.component.auto_install);
        assert_eq!(
            config.grant_scope,
            wf_integration::BrowserGrantScope::PerCall
        );

        assert!(transform_browser_config(BrowserConfigInput {
            grant_scope: Some("per_target".into()),
            ..Default::default()
        })
        .is_err());
        assert!(transform_browser_config(BrowserConfigInput {
            binary: Some("  ".into()),
            ..Default::default()
        })
        .is_err());
        assert!(transform_browser_config(BrowserConfigInput {
            call_timeout_ms: Some(0),
            ..Default::default()
        })
        .is_err());
        let wide = transform_browser_config(BrowserConfigInput {
            grant_scope: Some("per_execution".into()),
            server_name: Some("app-a".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            wide.grant_scope,
            wf_integration::BrowserGrantScope::PerExecution
        );
        assert_eq!(wide.server_name.as_deref(), Some("app-a"));
    }

    #[test]
    fn computer_container_backend_requires_a_url() {
        assert!(transform_computer_config(ComputerConfigInput {
            enabled: Some(true),
            backend: Some("container".into()),
            ..Default::default()
        })
        .is_err());
        let config = transform_computer_config(ComputerConfigInput {
            enabled: Some(true),
            backend: Some("container".into()),
            url: Some("http://127.0.0.1:3211/mcp".into()),
            token_env: Some("CUA_TOKEN".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(config.backend, wf_integration::ComputerBackend::Container);
        assert_eq!(config.token_env.as_deref(), Some("CUA_TOKEN"));
        assert!(!config.binary_required());
    }

    #[test]
    fn computer_reveal_and_deny_lists_are_normalized() {
        let config = transform_computer_config(ComputerConfigInput {
            reveal_tools: Some(vec![" run_script ".into()]),
            deny_tools: Some(vec!["kill_app".into()]),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(config.reveal_tools, vec!["run_script".to_string()]);
        assert!(config.tool_explicitly_allowed("run_script"));
        assert!(!config.tool_allowed("kill_app"));
    }
}
