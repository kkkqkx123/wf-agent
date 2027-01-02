//! Plugin-author contribution contracts: payload types and handler traits.
//!
//! These traits are what a plugin implements to contribute behavior
//! (nodes/tools/LLM/middleware) to the host. Registration-side machinery
//! (`ContributionManager`, `ContributionRegistrar`) stays in the host crate
//! `wf-plugin`.

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde_json::Value;

use crate::error::PluginResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginExecutionContext {
    pub node_id: String,
    pub inputs: Value,
    pub config: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginNodeResult {
    pub outputs: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginToolContext {
    pub args: Value,
    /// Plugin runtime configuration at dispatch time. Host adapters fill it
    /// from the owning plugin instance; payloads that omit it deserialize
    /// as null.
    #[serde(default)]
    pub config: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginToolResult {
    pub result: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginEventData {
    pub event_type: String,
    pub data: Value,
    /// Plugin runtime configuration at dispatch time; payloads that omit it
    /// deserialize as null.
    #[serde(default)]
    pub config: Value,
}

/// Next function type for middleware chains.
///
/// The caller passes the (possibly rewritten) context downstream; the
/// returned future resolves to the final context after the rest of the
/// chain (and any response-side rewrites on the way back up).
pub type NextFn = Box<dyn FnOnce(Value) -> BoxFuture<'static, PluginResult<Value>> + Send>;

// ── CLI contributions (declarative, host-rendered) ──────────────────────
// A CLI contribution describes interface surface as data: the host owns
// every widget, key binding and rendering decision. Sandboxed backends
// (Wasm, Lua) may only send these descriptions; executable UI stays on
// the native backend behind an explicit dispatch channel. The host
// validates each description and falls back to built-in behavior on any
// failure, so a bad contribution never breaks the session.
/// Applicability condition for a CLI command. Every listed screen or role
/// admits the command; empty lists admit everywhere. The host evaluates
/// the conjunction; unknown future fields must be ignored, never assumed.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginCliCondition {
    /// Screen names admitting the command (empty means every screen).
    #[serde(default)]
    pub screens: Vec<String>,
    /// Identity roles admitting the command (`owner`, `guest`; empty
    /// means every role).
    #[serde(default)]
    pub roles: Vec<String>,
    /// Only offer the command while connected to the server.
    #[serde(default)]
    pub require_connected: bool,
    /// Hide the command while any overlay or modal is open.
    #[serde(default)]
    pub hide_when_overlay: bool,
}

/// A real key binding a plugin declares for one of its commands. Unlike the
/// display-only `key_hint`, the host installs this into the keymap override
/// layer by command id. Modifiers are lowercase and the base key is either
/// a named key (`enter`, `esc`, ...) or a single character; the host parses
/// the chord string and rejects anything it cannot route.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginKeyBinding {
    /// Chord description such as `ctrl+k`, `alt+shift+s` or a single `g`.
    pub key: String,
    /// Keymap context name; absent or `global` targets the global layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

impl PluginKeyBinding {
    pub fn validate(&self) -> Result<(), String> {
        let mut base_count = 0usize;
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        for token in self.key.split('+').map(str::trim) {
            if token.is_empty() {
                return Err("key binding has an empty chord token".to_string());
            }
            let lower = token.to_ascii_lowercase();
            let modifier = match lower.as_str() {
                "ctrl" | "control" => Some(&mut ctrl),
                "alt" | "option" => Some(&mut alt),
                "shift" => Some(&mut shift),
                _ => None,
            };
            if let Some(flag) = modifier {
                if *flag {
                    return Err(format!("key binding repeats modifier '{lower}'"));
                }
                *flag = true;
                continue;
            }
            base_count += 1;
            let chars: Vec<char> = token.chars().collect();
            if chars.len() != 1 && !is_named_key(&lower) {
                return Err(format!("key binding has an unknown base key '{token}'"));
            }
        }
        if base_count != 1 {
            return Err("key binding needs exactly one base key".to_string());
        }
        Ok(())
    }
}

/// Named keys accepted as a chord base, mirroring the host chord parser.
const NAMED_KEYS: &[&str] = &[
    "enter",
    "esc",
    "tab",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "backspace",
    "delete",
    "space",
];

fn is_named_key(value: &str) -> bool {
    NAMED_KEYS.contains(&value)
}

/// One user-facing command contributed by a plugin: slash entry, palette
/// row and help line share this definition. The plugin id owns the
/// namespace: two plugins registering one id is a conflict, never an
/// override. Execution dispatch stays server-side; the CLI resolves the
/// name and routes arguments through the host command protocol.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginCliCommand {
    /// Stable command id (`<plugin>.<verb>`); doubles as the registry key.
    pub id: String,
    /// Short display title for palette rows and help.
    pub title: String,
    /// Palette group and help section.
    pub group: String,
    /// One-line description for palette filtering and help.
    pub description: String,
    /// Slash name without the leading slash (`None` hides the slash entry
    /// while keeping the palette row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slash_name: Option<String>,
    /// Extra slash spellings, all without the leading slash.
    #[serde(default)]
    pub slash_aliases: Vec<String>,
    /// Argument syntax shown in help (`""` when the command takes none).
    #[serde(default)]
    pub slash_argument: String,
    /// Whether the command appears in the command palette.
    #[serde(default = "default_palette")]
    pub palette: bool,
    /// Display-only default key hint (`"ctrl+k"`); the host keymap wins
    /// and launcher-owned keys are never granted through this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_hint: Option<String>,
    /// Real key binding the host installs by command id; absent means the
    /// plugin declares no key. Distinct from the display-only `key_hint`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_binding: Option<PluginKeyBinding>,
    /// Applicability condition evaluated by the host.
    #[serde(default)]
    pub when: PluginCliCondition,
}

fn default_palette() -> bool {
    true
}

impl PluginCliCommand {
    /// Reject ids and slash spellings the host could never route: empty
    /// keys, whitespace, or a leading slash. Palette rows without a slash
    /// name are also rejected so every listed command stays invokable.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("cli-command id must not be empty".to_string());
        }
        if self.id.chars().any(char::is_whitespace) {
            return Err(format!(
                "cli-command id '{}' must not contain whitespace",
                self.id
            ));
        }
        if self.id.starts_with('/') {
            return Err(format!(
                "cli-command id '{}' must not start with '/'",
                self.id
            ));
        }
        if self.title.trim().is_empty() {
            return Err(format!("cli-command '{}' needs a title", self.id));
        }
        match &self.slash_name {
            None if self.palette => {
                return Err(format!(
                    "cli-command '{}' is in the palette but has no slash name",
                    self.id
                ));
            }
            Some(name) => check_slash_spelling(&self.id, name)?,
            None => {}
        }
        for alias in &self.slash_aliases {
            check_slash_spelling(&self.id, alias)?;
        }
        if let Some(binding) = &self.key_binding {
            binding.validate().map_err(|err| {
                format!(
                    "cli-command '{}' has an invalid key binding: {err}",
                    self.id
                )
            })?;
        }
        Ok(())
    }
}

fn check_slash_spelling(id: &str, name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err(format!("cli-command '{id}' has an empty slash name"));
    }
    if name.starts_with('/') || name.chars().any(char::is_whitespace) {
        return Err(format!(
            "cli-command '{id}' slash name '{name}' must be a bare word"
        ));
    }
    Ok(())
}

/// One structured row in a declarative UI slot contribution.
///
/// Rows are literal text the host renders; the plugin never supplies a
/// drawing callback, so a sandboxed plugin gains no rendering surface.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginSlotRow {
    /// Heading row.
    Title { text: String },
    /// Label followed by a value.
    KeyValue { key: String, value: String },
    /// Deterministic progress row; `percent` is clamped to `0..=100` by the host.
    Progress { label: String, percent: u8 },
    /// Icon glyph followed by a text label.
    IconText { icon: String, text: String },
}

/// A plugin's declarative content for one named UI slot.
///
/// Mirrors the snapshot wire shape field for field. Activation registers
/// `rows` into `slot` at `order`; deactivation removes exactly this `id`.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginSlotContribution {
    /// Stable registry key (`<plugin>.<name>`).
    pub id: String,
    /// Slot name the host renders into (e.g. `sidebar`).
    pub slot: String,
    /// Stacking order within the slot.
    #[serde(default)]
    pub order: i32,
    /// Structured rows the host renders top to bottom.
    #[serde(default)]
    pub rows: Vec<PluginSlotRow>,
}

impl PluginSlotContribution {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() || self.id.chars().any(char::is_whitespace) {
            return Err("ui-slot id must be a non-empty bare word".to_string());
        }
        if !self.id.contains('.') {
            return Err(format!(
                "ui-slot id '{}' must look like '<plugin>.<name>'",
                self.id
            ));
        }
        if self.slot.trim().is_empty() {
            return Err(format!("ui-slot '{}' needs a slot name", self.id));
        }
        for row in &self.rows {
            let empty = match row {
                PluginSlotRow::Title { text } => text.trim().is_empty(),
                PluginSlotRow::KeyValue { key, value } => {
                    key.trim().is_empty() && value.trim().is_empty()
                }
                PluginSlotRow::Progress { label, .. } => label.trim().is_empty(),
                PluginSlotRow::IconText { icon, text } => {
                    icon.trim().is_empty() && text.trim().is_empty()
                }
            };
            if empty {
                return Err(format!("ui-slot '{}' has an empty row", self.id));
            }
        }
        Ok(())
    }
}

/// One completion source contributed by a plugin: a set of trigger
/// characters plus the static items offered under them. The host tries
/// sources in registration order and shows the first hit; dynamic
/// providers re-register on change instead of holding callbacks.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginCompletionItem {
    /// Text inserted on accept.
    pub value: String,
    /// Display label (defaults to the value in the host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// One-line description shown beside the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Static completion source; `id` is the registry key.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginCompletionSource {
    pub id: String,
    /// Trigger characters activating this source (`#`, `@`, `/`).
    pub trigger_chars: Vec<String>,
    /// Items offered while the trigger is active.
    #[serde(default)]
    pub items: Vec<PluginCompletionItem>,
}

impl PluginCompletionSource {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("completion-provider id must not be empty".to_string());
        }
        if self.trigger_chars.is_empty() {
            return Err(format!(
                "completion-provider '{}' needs at least one trigger character",
                self.id
            ));
        }
        for trigger in &self.trigger_chars {
            if trigger.is_empty() || trigger.chars().any(char::is_whitespace) {
                return Err(format!(
                    "completion-provider '{}' has an invalid trigger",
                    self.id
                ));
            }
        }
        for item in &self.items {
            if item.value.is_empty() {
                return Err(format!(
                    "completion-provider '{}' has an item with an empty value",
                    self.id
                ));
            }
        }
        Ok(())
    }
}

/// One settings row contributed by a plugin. Values live under the
/// visitor's `plugins.<plugin>.<key>` namespace; changing one redraws
/// every settings card through the host, never through plugin code.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginSettingField {
    /// Dotted key (`<plugin>.<name>`); doubles as the registry key.
    pub key: String,
    /// Display label for the settings row.
    pub label: String,
    /// Allowed values; empty means free-form text.
    #[serde(default)]
    pub values: Vec<String>,
    /// Value used when nothing is stored.
    pub fallback: String,
}

impl PluginSettingField {
    pub fn validate(&self) -> Result<(), String> {
        if !self.key.contains('.') || self.key.trim().is_empty() {
            return Err(format!(
                "setting-field key '{}' must look like '<plugin>.<name>'",
                self.key
            ));
        }
        if self.key.chars().any(char::is_whitespace) {
            return Err(format!(
                "setting-field key '{}' must not contain whitespace",
                self.key
            ));
        }
        if !self.values.is_empty() && !self.values.contains(&self.fallback) {
            return Err(format!(
                "setting-field '{}' fallback is not one of its values",
                self.key
            ));
        }
        Ok(())
    }
}

/// Declarative tool-call and tool-result summaries for one tool. The host
/// substitutes `{args}` (compact argument text) and `{result}` (truncated
/// result text) into the templates and renders the outcome with the
/// theme; unknown placeholders stay verbatim so typos stay visible.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginToolSummary {
    /// Tool name this summary renders; doubles as the registry key.
    pub tool_name: String,
    /// Template for the pending/running call line.
    #[serde(default)]
    pub call_template: String,
    /// Template for the settled result line.
    #[serde(default)]
    pub result_template: String,
}

impl PluginToolSummary {
    pub fn validate(&self) -> Result<(), String> {
        if self.tool_name.trim().is_empty() {
            return Err("tool-summary tool name must not be empty".to_string());
        }
        if self.call_template.is_empty() && self.result_template.is_empty() {
            return Err(format!(
                "tool-summary '{}' needs at least one template",
                self.tool_name
            ));
        }
        Ok(())
    }
}

/// Render one tool summary template: `{args}` takes the compact argument
/// text, `{result}` the truncated result text. Display-only; the stored
/// tool payload never changes.
pub fn render_tool_summary(template: &str, args: &str, result: &str) -> String {
    template.replace("{args}", args).replace("{result}", result)
}

/// One literal Markdown rewrite applied to transcript surfaces before the
/// host renders. Rules run in registration order; each sees the previous
/// rule's output. Literal replacement only, so a rule can never diverge
/// into backtracking or capture-group surprises.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginMarkdownRule {
    /// Rule id; doubles as the registry key.
    pub id: String,
    /// Literal text to replace (never empty, never a pattern).
    pub pattern: String,
    /// Replacement text.
    #[serde(default)]
    pub replacement: String,
    /// Surfaces the rule runs on (`user`, `assistant`, `thinking`,
    /// `custom`, `summary`); empty means every surface.
    #[serde(default)]
    pub surfaces: Vec<String>,
}

impl PluginMarkdownRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("markdown-transformer id must not be empty".to_string());
        }
        if self.pattern.is_empty() {
            return Err(format!(
                "markdown-transformer '{}' needs a non-empty pattern",
                self.id
            ));
        }
        Ok(())
    }
}

/// Apply literal Markdown rules in order. Rules whose pattern is empty
/// are skipped so one bad entry cannot erase the whole document.
pub fn apply_markdown_rules(text: &str, rules: &[PluginMarkdownRule]) -> String {
    let mut out = text.to_string();
    for rule in rules {
        if rule.pattern.is_empty() {
            continue;
        }
        out = out.replace(rule.pattern.as_str(), rule.replacement.as_str());
    }
    out
}

// ── external integration backends (declarative, host-supervised) ──────
// An integration backend names one shared external capability: a command
// or endpoint plus the tool prefix the host exposes for it. Execution
// still travels through the paired `tool` / `tool-type` contributions
// (or host-issued REST tools); the backend only carries the
// connection-level facts the bridge needs to validate, namespace and
// diagnose the tool set as one unit. The contract is synchronous data,
// so every backend (native, Lua, Wasm) may declare it through the
// manifest; network-backed execution stays native-gated at the bridge.
/// Where one integration backend is reached.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginIntegrationTransport {
    /// Spawn a subprocess per call. The host owns supervision and
    /// timeouts; the guest never manages the process directly.
    Subprocess {
        command: String,
        #[serde(default)]
        args: Vec<String>,
    },
    /// Talk to an already reachable HTTP endpoint.
    Endpoint { url: String },
}

/// Default per-call budget (milliseconds) for an integration backend
/// that names none. Matches the surrounding external-service default.
pub const DEFAULT_INTEGRATION_TIMEOUT_MS: u64 = 30_000;

/// One shared external capability contributed by a plugin.
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginIntegrationBackend {
    /// Backend name; doubles as the registry key and the fallback tool
    /// prefix (`"{name}_"`).
    pub name: String,
    /// Human-readable summary for status surfaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How the capability is reached.
    pub transport: PluginIntegrationTransport,
    /// Prefix namespacing this backend's tools away from host tool ids.
    /// Empty falls back to `"{name}_"` via [`Self::effective_prefix`].
    #[serde(default)]
    pub tool_prefix: String,
    /// Tool allowlist intersected with the discovered catalogue.
    /// Empty means the whole catalogue. Entries name full tool ids.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Per-call overall timeout in milliseconds.
    #[serde(default = "default_integration_timeout_ms")]
    pub timeout_ms: u64,
    /// Default risk for tools that carry none (`read_only` / `write` /
    /// `execute`). Unknown levels fail closed to `execute` at the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
}

fn default_integration_timeout_ms() -> u64 {
    DEFAULT_INTEGRATION_TIMEOUT_MS
}

impl PluginIntegrationBackend {
    /// Effective tool prefix: the declared one, or `"{name}_"` when the
    /// declaration leaves it blank.
    pub fn effective_prefix(&self) -> String {
        if self.tool_prefix.trim().is_empty() {
            format!("{}_", self.name.trim())
        } else {
            self.tool_prefix.clone()
        }
    }

    /// Whether one tool id falls in this backend's scope: it carries the
    /// effective prefix, and when the allowlist is non-empty it is listed
    /// there by its full tool id.
    pub fn is_tool_in_scope(&self, tool_id: &str) -> bool {
        if !tool_id.starts_with(self.effective_prefix().as_str()) {
            return false;
        }
        if self.allowed_tools.is_empty() {
            return true;
        }
        self.allowed_tools.iter().any(|entry| entry == tool_id)
    }

    /// Intersect tool ids with this backend's scope, preserving input order.
    pub fn scoped_tools(&self, tool_ids: &[String]) -> Vec<String> {
        tool_ids
            .iter()
            .filter(|id| self.is_tool_in_scope(id))
            .cloned()
            .collect()
    }

    /// Allowlist entries naming no owned tool. Late catalogue discovery
    /// keeps these warnings, never errors.
    pub fn allowlist_misses(&self, owned_tool_ids: &[String]) -> Vec<String> {
        self.allowed_tools
            .iter()
            .filter(|entry| !owned_tool_ids.iter().any(|id| id == *entry))
            .cloned()
            .collect()
    }

    /// Owned prefixed tools excluded by a non-empty allowlist.
    pub fn out_of_scope_prefixed(&self, owned_tool_ids: &[String]) -> Vec<String> {
        if self.allowed_tools.is_empty() {
            return Vec::new();
        }
        let prefix = self.effective_prefix();
        owned_tool_ids
            .iter()
            .filter(|id| id.starts_with(prefix.as_str()) && !self.is_tool_in_scope(id))
            .cloned()
            .collect()
    }

    /// Fail-closed admission check shared by every registration path.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("integration-backend name must not be empty".to_string());
        }
        if !self
            .name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(format!(
                "integration-backend '{}' must be [a-zA-Z0-9-_]",
                self.name
            ));
        }
        match &self.transport {
            PluginIntegrationTransport::Subprocess { command, args } => {
                if command.trim().is_empty() {
                    return Err(format!(
                        "integration-backend '{}' names an empty subprocess command",
                        self.name
                    ));
                }
                if command.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "integration-backend '{}' command must be a bare name or a path, not a shell line",
                        self.name
                    ));
                }
                if args.iter().any(|arg| arg.is_empty()) {
                    return Err(format!(
                        "integration-backend '{}' carries a blank subprocess argument",
                        self.name
                    ));
                }
            }
            PluginIntegrationTransport::Endpoint { url } => {
                let trimmed = url.trim();
                if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
                    return Err(format!(
                        "integration-backend '{}' endpoint must be an http(s) URL",
                        self.name
                    ));
                }
            }
        }
        if !self.tool_prefix.is_empty()
            && (self.tool_prefix.chars().any(char::is_whitespace)
                || !self
                    .tool_prefix
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ':'))
        {
            return Err(format!(
                "integration-backend '{}' tool prefix must be [a-zA-Z0-9-_:]",
                self.name
            ));
        }
        if self
            .allowed_tools
            .iter()
            .any(|name| name.trim().is_empty() || name.chars().any(char::is_whitespace))
        {
            return Err(format!(
                "integration-backend '{}' allowlist must not contain blanks",
                self.name
            ));
        }
        if self.timeout_ms < 1 {
            return Err(format!(
                "integration-backend '{}' timeoutMs must be at least 1",
                self.name
            ));
        }
        if let Some(level) = self.risk_level.as_deref() {
            match level.to_ascii_lowercase().as_str() {
                "read_only" | "readonly" | "write" | "execute" => {}
                _ => {
                    return Err(format!(
                        "integration-backend '{}' risk level must be read_only, write or execute",
                        self.name
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Outcome of one middleware guest call: whether the chain continues and
/// which context travels onward.
#[derive(Debug, Clone, PartialEq)]
pub struct MiddlewareOutcome {
    pub proceed: bool,
    pub context: Value,
}

/// Parse a middleware guest response against the incoming context.
///
/// - JSON `true`/`false` selects proceed/skip with the context unchanged
///   (legacy boolean protocol).
/// - An object carrying `proceed` (default `true`) and/or `context`
///   (default: the incoming value) rewrites the request.
/// - Anything else keeps the legacy behavior: proceed with the incoming
///   context, so old guests are unaffected. Replacement is whole-value;
///   no merge-patch semantics are applied.
pub fn parse_middleware_outcome(response: &Value, incoming: &Value) -> MiddlewareOutcome {
    if let Some(proceed) = response.as_bool() {
        return MiddlewareOutcome {
            proceed,
            context: incoming.clone(),
        };
    }
    if let Some(object) = response.as_object() {
        if object.contains_key("proceed") || object.contains_key("context") {
            let proceed = object
                .get("proceed")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let context = object
                .get("context")
                .cloned()
                .unwrap_or_else(|| incoming.clone());
            return MiddlewareOutcome { proceed, context };
        }
    }
    MiddlewareOutcome {
        proceed: true,
        context: incoming.clone(),
    }
}

/// Outcome of one CLI input-chain handler: pass the text through,
/// rewrite it for the next handler, or take over with a direct echo that
/// skips the default dispatch path. Context travels as JSON
/// (`{"text": ..., "slash": ...}`); handlers only rewrite `text`.
#[derive(Debug, Clone, PartialEq)]
pub enum CliInputOutcome {
    /// Keep `text` unchanged and run the next handler.
    Pass,
    /// Replace the buffer text and run the next handler.
    Rewrite(String),
    /// Skip remaining handlers and the default path; `echo` is shown
    /// directly as the command result.
    Takeover(String),
}

/// Parse one CLI input-chain guest response against the incoming buffer
/// text. Shapes: `true` passes, `false` takes over with an empty echo
/// (legacy boolean protocol); `{"action": "pass"}` passes,
/// `{"action": "rewrite", "text": "..."}` rewrites,
/// `{"action": "takeover", "echo": "..."}` takes over. Anything else
/// passes with the incoming text so old guests never break dispatch.
pub fn parse_cli_input_outcome(response: &Value, incoming_text: &str) -> CliInputOutcome {
    if let Some(pass) = response.as_bool() {
        if pass {
            return CliInputOutcome::Pass;
        }
        return CliInputOutcome::Takeover(String::new());
    }
    if let Some(object) = response.as_object() {
        let action = object
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("pass");
        match action {
            "rewrite" => {
                if let Some(text) = object.get("text").and_then(Value::as_str) {
                    return CliInputOutcome::Rewrite(text.to_string());
                }
                return CliInputOutcome::Pass;
            }
            "takeover" => {
                let echo = object.get("echo").and_then(Value::as_str).unwrap_or("");
                return CliInputOutcome::Takeover(echo.to_string());
            }
            _ => return CliInputOutcome::Pass,
        }
    }
    let _ = incoming_text;
    CliInputOutcome::Pass
}

/// Apply one input-chain outcome to the running buffer text. Returns the
/// new text plus whether the chain took over (with its direct echo).
/// A handler failure must call this with `Pass` so dispatch falls back to
/// the built-in path instead of stalling the session.
pub fn apply_cli_input_outcome(text: &str, outcome: CliInputOutcome) -> (String, Option<String>) {
    match outcome {
        CliInputOutcome::Pass => (text.to_string(), None),
        CliInputOutcome::Rewrite(next) => (next, None),
        CliInputOutcome::Takeover(echo) => (text.to_string(), Some(echo)),
    }
}

#[async_trait]
pub trait PluginNodeHandler: Send + Sync {
    async fn execute(&self, ctx: PluginExecutionContext) -> PluginResult<PluginNodeResult>;
}

#[async_trait]
pub trait PluginToolExecutor: Send + Sync {
    async fn execute(&self, ctx: PluginToolContext) -> PluginResult<PluginToolResult>;
}

// ── low-level LLM codec ─────────────────────────────────────────────
// A codec contributes a full wire protocol format: request building,
// response and stream-chunk parsing, tool conversion and token counting.
// The contract is synchronous and JSON-based so Lua tables and native
// dispatch buffers share one shape. The host builds the actual HTTP
// request from the returned description and translates the returned
// values into its own LLM types; `parse_response` / `parse_stream_chunk`
// results must therefore follow the host `LlmResult` / stream-event JSON
// shapes documented by the runtime adapter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CodecHttpRequest {
    /// HTTP method, e.g. `POST`.
    pub method: String,
    /// Fully joined URL, query parameters included.
    pub url: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    /// JSON body; `Value::Null` sends no body.
    #[serde(default)]
    pub body: Value,
}

pub trait PluginLlmCodec: Send + Sync {
    /// Describe the HTTP request for a structured LLM request and profile
    /// (both passed as JSON). The host constructs the request from it.
    fn build_request(&self, request: Value, profile: Value) -> PluginResult<CodecHttpRequest>;
    /// Parse a complete response body into the host `LlmResult` JSON shape.
    fn parse_response(&self, body: &str, request: Value) -> PluginResult<Value>;
    /// Parse one SSE data payload into the host stream-event JSON shape,
    /// or `None` for payloads carrying no event.
    fn parse_stream_chunk(&self, chunk: &str) -> PluginResult<Option<Value>> {
        let _ = chunk;
        Ok(None)
    }
    /// Convert tool definitions (JSON array) into the format's tool schemas.
    fn convert_tools(&self, tools: Value) -> PluginResult<Value> {
        Ok(tools)
    }
    /// Extract tool calls from a parsed result (host `LlmResult` JSON shape).
    fn parse_tool_calls(&self, result: Value) -> PluginResult<Value> {
        let _ = result;
        Ok(Value::Array(Vec::new()))
    }
    /// Describe a token-counting request, or `None` when the format exposes
    /// no counting endpoint (the host falls back to local estimation).
    fn build_count_tokens_request(
        &self,
        request: Value,
        profile: Value,
    ) -> PluginResult<Option<CodecHttpRequest>> {
        let _ = (request, profile);
        Ok(None)
    }
    /// Parse a counting response body into input tokens. No default: a codec
    /// that describes a counting request must implement this explicitly so a
    /// missing implementation fails loudly instead of reporting `0` tokens.
    fn parse_count_tokens_response(&self, body: Value) -> PluginResult<u32> {
        let _ = body;
        Err(crate::error::PluginError::Internal(
            "codec does not implement parse_count_tokens_response".to_string(),
        ))
    }
}

#[async_trait]
pub trait PluginEventHandler: Send + Sync {
    async fn handle(&self, event: PluginEventData) -> PluginResult<()>;
}

// ── provider authentication ───────────────────────────────────────────
// A plugin contributes the login / refresh / resolve contract for one
// provider. The contract is synchronous and JSON-based so Lua tables,
// native dispatch buffers and wasm guest calls share one shape. The host
// owns the login session, the credential store and the request pipeline:
// it calls the plugin on its own schedule and persists the produced
// credential. Plugins stay stateless between calls; all flow state
// travels through the opaque `session` value.
/// Static metadata about a contributed auth implementation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthDescriptor {
    /// Display name, e.g. "Claude (Pro/Max Subscription)".
    pub name: String,
    /// True when access is subscription-backed (non-metered).
    #[serde(default)]
    pub is_subscription: bool,
    /// Selector label for the login option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_label: Option<String>,
}

/// One event rendered to the user during login. Mirrors the host's
/// auth-event vocabulary; the host maps it onto its own interaction type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginAuthEvent {
    /// Informational line.
    Info { message: String },
    /// Authorization URL to open, with optional instructions.
    AuthUrl {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    /// Device-code challenge (RFC 8628).
    DeviceCode {
        user_code: String,
        verification_uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Progress line.
    Progress { message: String },
}

/// One option of a select prompt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginAuthOption {
    pub label: String,
    pub value: String,
}

/// One input prompt the host must answer before the flow continues.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginAuthPrompt {
    Text {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
    Secret {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
    Select {
        message: String,
        options: Vec<PluginAuthOption>,
    },
    ManualCode {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
}

/// What a login step expects the host to do next.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "next", rename_all = "snake_case")]
pub enum PluginAuthNext {
    /// Waiting on an external event; the host polls.
    Pending,
    /// The host must collect one input, then call submit.
    AwaitingInput { prompt: PluginAuthPrompt },
    /// The flow produced a credential; the host persists it.
    Completed { credential: Value },
    /// The flow failed.
    Failed { error: String },
}

/// The first step of a login flow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginLoginChallenge {
    /// Events to render immediately.
    #[serde(default)]
    pub events: Vec<PluginAuthEvent>,
    /// Opaque session state the host passes back on poll / submit.
    pub session: Value,
    /// What the host should do next.
    pub next: PluginAuthNext,
}

/// One transition after a poll or submit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginLoginStep {
    /// Events produced by this step.
    #[serde(default)]
    pub events: Vec<PluginAuthEvent>,
    /// Opaque session state for the following step.
    pub session: Value,
    /// What the host should do next.
    pub next: PluginAuthNext,
}

/// Plugin-contributed provider authentication.
pub trait PluginLlmAuth: Send + Sync {
    /// Static metadata for status UIs and login pickers.
    fn describe(&self) -> PluginResult<AuthDescriptor>;

    /// Begin the login flow: render the challenge and report what the host
    /// should do next. `config` carries the provider's declared auth
    /// parameters (endpoints, client id, scopes, flow) verbatim.
    /// Implementations must not block on the user.
    fn login_start(&self, config: Value) -> PluginResult<PluginLoginChallenge>;

    /// Advance a polling step; the host calls this on an interval while
    /// the flow is pending.
    fn login_poll(&self, session: Value) -> PluginResult<PluginLoginStep>;

    /// Accept user input for a step awaiting it.
    fn login_submit(&self, session: Value, input: String) -> PluginResult<PluginLoginStep>;

    /// Exchange a refresh token; returns the new credential JSON
    /// (`{access, refresh, expires, is_subscription, extra?}`).
    fn refresh(&self, credential: Value) -> PluginResult<Value>;

    /// Derive request auth from a valid credential JSON. The result
    /// carries `api_key` / `headers` / `base_url` / `is_subscription` /
    /// `source`; a null result means not configured.
    fn resolve(&self, credential: Value) -> PluginResult<Value>;
}

// ── image generation ────────────────────────────────────────────────
// A plugin contributes an image generation implementation for one provider.
// The contract is synchronous and JSON-based like the codec/auth
// contracts: `context` carries the resolved endpoint plus credential
// (`{base_url, api_key, model, headers?}`), `prompt` is the text prompt
// and `options` carries `{size?, quality?, count?, response_format?}`.
// The result follows the host `ImagesResult` JSON shape
// (`{images: [{b64_json?, url?, revised_prompt?}], created?}`). Network
// implementations must run on the native backend (same constraint as
// `llm-auth`); Lua/Wasm sandboxes have no HTTP.
pub trait PluginLlmImages: Send + Sync {
    /// Display name, e.g. "Acme Images".
    fn name(&self) -> String;
    /// Generate images for a prompt under the given context and options.
    fn generate_images(
        &self,
        context: Value,
        prompt: String,
        options: Value,
    ) -> PluginResult<Value>;
}

#[async_trait]
pub trait PluginMiddlewareHandler: Send + Sync {
    /// Handle one middleware phase. Implementations may rewrite `context`
    /// before passing it to `next`; the returned value is the final context
    /// after the rest of the chain. Returning without calling `next`
    /// short-circuits the chain with the returned context.
    async fn handle(&self, context: Value, next: NextFn) -> PluginResult<Value>;
}

// ── retrieval extensions (advisory, native-dispatched) ──
// Advisory plugin shapes for text analysis, retrieval shaping, vector
// encodings and the ingest, routing, postprocess and judge hooks.
// Snapshot-style inputs carry a `protocol_version` (currently one);
// typed text-plus-options hooks evolve through `options` instead.
// The host owns translation and validation; implementations stay
// synchronous and side-effect free so the default chain never changes.
// Only the native backend dispatches these; Lua/Wasm hosts expose no
// retrieval channel.
/// Plugin-contributed text analyzer for full-text filters.
///
/// Pure tokenize and normalize hook: the host applies one analyzer
/// definition to memory scans, embedded scans and server text index configuration so
/// the three backends stay consistent. Network access is forbidden.
pub trait PluginTextAnalyzer: Send + Sync {
    /// Analyzer name referenced by a filter policy.
    fn name(&self) -> String;
    /// Split `text` into search tokens; empty output matches nothing.
    fn analyze(&self, text: String) -> PluginResult<Vec<String>>;
}

/// Plugin-contributed vector encoding for sparse and
/// multi-vector shapes.
///
/// Pure encoding hook: the host owns the storage contract and dimension
/// checks, the plugin only maps text plus options to a sparse or
/// multi-vector JSON shape. Absent encodings keep the dense path
/// unchanged. Implementations must stay synchronous and side-effect free.
pub trait PluginVectorEncoding: Send + Sync {
    /// Encoding name referenced by a collection policy.
    fn name(&self) -> String;
    /// Encode `text` with `options` into a sparse or multi-vector JSON shape.
    fn encode(&self, text: String, options: Value) -> PluginResult<Value>;
}

/// Plugin-contributed metadata extraction for ingest enrichment.
///
/// Pure mapping hook: the host owns chunking and writes, the plugin only
/// suggests string metadata merged onto the document. Output must be a JSON
/// object with scalar values; absent extractors keep the input metadata
/// unchanged. Implementations must stay synchronous and side-effect free.
pub trait PluginMetadataExtractor: Send + Sync {
    /// Extractor name referenced by an ingest policy.
    fn name(&self) -> String;
    /// Suggest metadata for `text` with `options` as a JSON object.
    fn extract(&self, text: String, options: Value) -> PluginResult<Value>;
}

/// Plugin-contributed chunk splitting for semantic strategies.
///
/// Pure splitting hook: the host owns embedding and writes, the plugin only
/// suggests content pieces. Output must be a JSON array of objects carrying
/// a non-empty `content` string; absent splitters keep the built-in splitter.
/// Implementations must stay synchronous and side-effect free.
pub trait PluginChunkSplitter: Send + Sync {
    /// Splitter name referenced by an ingest policy.
    fn name(&self) -> String;
    /// Split `text` with `options` into a JSON array of content pieces.
    fn split(&self, text: String, options: Value) -> PluginResult<Value>;
}

/// Plugin-contributed route selection for semantic routing.
///
/// Pure selection hook: input carries
/// a read-only snapshot of the query plus candidate target names, output
/// carries the selected subset. Unknown names are skipped, an empty
/// suggestion defers to the full candidate list. Implementations must stay
/// synchronous and side-effect free.
pub trait PluginRouteSelector: Send + Sync {
    /// Suggest the target subset for one retrieval input.
    fn select(&self, input: Value) -> PluginResult<Value>;
}

/// Plugin-contributed postprocessing for diversity and filtering.
///
/// Pure shaping hook: input carries
/// a read-only snapshot of the query plus ranked candidates, output carries
/// the reordered or filtered suggestion. Every suggestion is validated so
/// unknown ids never reach execution. Implementations must stay synchronous
/// and side-effect free.
pub trait PluginPostprocessor: Send + Sync {
    /// Suggest postprocessed order for one retrieval input.
    fn process(&self, input: Value) -> PluginResult<Value>;
}

/// Plugin-contributed evaluation judge for answer scoring.
///
/// Pure scoring hook: input carries the query, the answer and the contexts,
/// output carries a zero-to-one score plus an optional reason. Out-of-range
/// scores are rejected and the caller keeps its heuristic score.
/// Implementations must stay synchronous and side-effect free.
pub trait PluginEvalJudge: Send + Sync {
    /// Score one answer for an evaluation input.
    fn judge(&self, input: Value) -> PluginResult<Value>;
}

/// Outcome of one plugin hook call, parsed from the guest response.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginHookOutcome {
    Continue,
    Veto { reason: String },
    Replace { summaries: Value },
}

/// Parse one hook guest response. Shapes: JSON `true` continues,
/// `false` vetoes with a default reason (legacy boolean protocol);
/// `{"action": "continue"}` continues,
/// `{"action": "veto", "reason": "..."}` vetoes,
/// `{"action": "replace", "summaries": [...]}` replaces.
/// Anything else continues so old guests never break dispatch.
/// Replacement is whole-value; the host validates the summaries shape
/// before applying.
pub fn parse_hook_outcome(response: &Value) -> PluginHookOutcome {
    if let Some(proceed) = response.as_bool() {
        if proceed {
            return PluginHookOutcome::Continue;
        }
        return PluginHookOutcome::Veto {
            reason: "plugin veto".to_string(),
        };
    }
    if let Some(object) = response.as_object() {
        match object
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("continue")
        {
            "veto" => {
                let reason = object
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("plugin veto");
                return PluginHookOutcome::Veto {
                    reason: reason.to_string(),
                };
            }
            "replace" => {
                let summaries = object.get("summaries").cloned().unwrap_or(Value::Null);
                return PluginHookOutcome::Replace { summaries };
            }
            _ => return PluginHookOutcome::Continue,
        }
    }
    PluginHookOutcome::Continue
}

/// Sync hook handler contributed by a plugin: observes one engine hook
/// point. Called with the hook data map plus an optional snapshot; the
/// returned value encodes the outcome via [`parse_hook_outcome`].
/// Only the native and Lua backends dispatch this; Wasm exposes no hook
/// channel, mirroring the compaction advisor precedent.
pub trait PluginHookHandler: Send + Sync {
    /// Handle one hook notification. `snapshot` carries the calling
    /// point's message snapshot as JSON when the point has one (the
    /// compression signal), `None` otherwise.
    fn handle(&self, data: Value, snapshot: Option<Value>) -> PluginResult<Value>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outcome_bool_is_legacy_proceed_flag() {
        let incoming = json!({"a": 1});
        let out = parse_middleware_outcome(&json!(true), &incoming);
        assert_eq!(
            out,
            MiddlewareOutcome {
                proceed: true,
                context: incoming.clone(),
            }
        );
        let out = parse_middleware_outcome(&json!(false), &incoming);
        assert!(!out.proceed);
        assert_eq!(out.context, incoming);
    }

    #[test]
    fn outcome_envelope_rewrites_context() {
        let incoming = json!({"a": 1});
        let response = json!({"proceed": true, "context": {"a": 2}});
        let out = parse_middleware_outcome(&response, &incoming);
        assert!(out.proceed);
        assert_eq!(out.context, json!({"a": 2}));

        let response = json!({"proceed": false, "context": {"stop": true}});
        let out = parse_middleware_outcome(&response, &incoming);
        assert!(!out.proceed);
        assert_eq!(out.context, json!({"stop": true}));
    }

    #[test]
    fn outcome_envelope_fields_default() {
        let incoming = json!({"a": 1});
        let out = parse_middleware_outcome(&json!({"context": {"b": 2}}), &incoming);
        assert!(out.proceed);
        assert_eq!(out.context, json!({"b": 2}));

        let out = parse_middleware_outcome(&json!({"proceed": false}), &incoming);
        assert!(!out.proceed);
        assert_eq!(out.context, incoming);
    }

    #[test]
    fn cli_input_outcome_passes_rewrites_and_takes_over_in_order() {
        assert_eq!(
            parse_cli_input_outcome(&json!(true), "hi"),
            CliInputOutcome::Pass
        );
        assert_eq!(
            parse_cli_input_outcome(&json!(false), "hi"),
            CliInputOutcome::Takeover(String::new())
        );
        assert_eq!(
            parse_cli_input_outcome(&json!({"action": "rewrite", "text": "/help"}), "hi"),
            CliInputOutcome::Rewrite("/help".to_string())
        );
        assert_eq!(
            parse_cli_input_outcome(&json!({"action": "takeover", "echo": "done"}), "hi"),
            CliInputOutcome::Takeover("done".to_string())
        );
        assert_eq!(
            parse_cli_input_outcome(&json!(null), "hi"),
            CliInputOutcome::Pass
        );
        let (text, echo) = apply_cli_input_outcome("hi", CliInputOutcome::Rewrite("/help".into()));
        assert_eq!(text, "/help");
        assert_eq!(echo, None);
        let (_, echo) = apply_cli_input_outcome("hi", CliInputOutcome::Takeover("done".into()));
        assert_eq!(echo.as_deref(), Some("done"));
    }

    #[test]
    fn outcome_unknown_shapes_fall_back_to_legacy() {
        let incoming = json!({"a": 1});
        for response in [
            json!(null),
            json!(42),
            json!("x"),
            json!([1]),
            json!({"other": 1}),
        ] {
            let out = parse_middleware_outcome(&response, &incoming);
            assert!(out.proceed, "response: {response}");
            assert_eq!(out.context, incoming, "response: {response}");
        }
    }

    fn cli_command() -> PluginCliCommand {
        PluginCliCommand {
            id: "review.run".to_string(),
            title: "Run review".to_string(),
            group: "Review".to_string(),
            description: "Review the current diff".to_string(),
            slash_name: Some("review".to_string()),
            slash_aliases: vec!["rev".to_string()],
            slash_argument: "[path]".to_string(),
            palette: true,
            key_hint: None,
            key_binding: None,
            when: PluginCliCondition::default(),
        }
    }

    #[test]
    fn cli_command_accepts_a_routable_definition() {
        assert!(cli_command().validate().is_ok());
    }

    #[test]
    fn plugin_key_binding_accepts_chords_and_rejects_bad_ones() {
        for chord in ["ctrl+k", "alt+shift+s", "g", "esc", "control+r"] {
            assert!(
                PluginKeyBinding {
                    key: chord.to_string(),
                    context: None,
                }
                .validate()
                .is_ok(),
                "chord: {chord}"
            );
        }
        for chord in ["", "ctrl", "ctrl+ctrl+k", "a+b", "ctrl++k"] {
            assert!(
                PluginKeyBinding {
                    key: chord.to_string(),
                    context: Some("global".to_string()),
                }
                .validate()
                .is_err(),
                "chord: {chord}"
            );
        }
        let mut command = cli_command();
        command.key_binding = Some(PluginKeyBinding {
            key: "ctrl+k".to_string(),
            context: Some("global".to_string()),
        });
        assert!(command.validate().is_ok());
        command.key_binding = Some(PluginKeyBinding {
            key: "nonsense++".to_string(),
            context: None,
        });
        assert!(command.validate().is_err());
    }

    #[test]
    fn plugin_slot_contribution_validates_rows() {
        let slot = PluginSlotContribution {
            id: "review.status".to_string(),
            slot: "footer.main".to_string(),
            order: 0,
            rows: vec![
                PluginSlotRow::Title {
                    text: "Review".to_string(),
                },
                PluginSlotRow::Progress {
                    label: "done".to_string(),
                    percent: 80,
                },
            ],
        };
        assert!(slot.validate().is_ok());
        let mut bad = slot;
        bad.id = "nodottedname".to_string();
        assert!(bad.validate().is_err());
        bad = PluginSlotContribution {
            id: "review.status".to_string(),
            slot: String::new(),
            order: 0,
            rows: Vec::new(),
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn cli_command_rejects_unroutable_definitions() {
        let mut bad = cli_command();
        bad.id = "has space".to_string();
        assert!(bad.validate().is_err());
        let mut bad = cli_command();
        bad.slash_name = None;
        assert!(bad.validate().is_err());
        let mut bad = cli_command();
        bad.slash_aliases = vec!["/lead".to_string()];
        assert!(bad.validate().is_err());
        let mut ok = cli_command();
        ok.palette = false;
        ok.slash_name = None;
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn completion_source_rejects_missing_triggers() {
        let source = PluginCompletionSource {
            id: "issues".to_string(),
            trigger_chars: vec!["#".to_string()],
            items: vec![PluginCompletionItem {
                value: "#12".to_string(),
                label: None,
                description: None,
            }],
        };
        assert!(source.validate().is_ok());
        let empty = PluginCompletionSource {
            id: "issues".to_string(),
            trigger_chars: vec![],
            items: vec![],
        };
        assert!(empty.validate().is_err());
    }

    #[test]
    fn setting_field_requires_dotted_key_and_known_fallback() {
        let field = PluginSettingField {
            key: "review.style".to_string(),
            label: "Review style".to_string(),
            values: vec!["short".to_string(), "full".to_string()],
            fallback: "short".to_string(),
        };
        assert!(field.validate().is_ok());
        let bad = PluginSettingField {
            key: "nodot".to_string(),
            ..field.clone()
        };
        assert!(bad.validate().is_err());
        let bad = PluginSettingField {
            fallback: "other".to_string(),
            ..field.clone()
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn tool_summary_renders_placeholders_literally() {
        let summary = PluginToolSummary {
            tool_name: "grep".to_string(),
            call_template: "search {args}".to_string(),
            result_template: "{result} hits".to_string(),
        };
        assert!(summary.validate().is_ok());
        assert_eq!(
            render_tool_summary(&summary.call_template, "-r foo", ""),
            "search -r foo"
        );
        assert_eq!(
            render_tool_summary(&summary.result_template, "", "12"),
            "12 hits"
        );
        assert_eq!(render_tool_summary("{oops}", "a", "b"), "{oops}");
    }

    #[test]
    fn markdown_rules_chain_in_order_and_skip_empty() {
        let rules = vec![
            PluginMarkdownRule {
                id: "arrows".to_string(),
                pattern: "-->".to_string(),
                replacement: "→".to_string(),
                surfaces: vec![],
            },
            PluginMarkdownRule {
                id: "empty".to_string(),
                pattern: String::new(),
                replacement: "gone".to_string(),
                surfaces: vec![],
            },
        ];
        assert!(rules[0].validate().is_ok());
        assert!(rules[1].validate().is_err());
        assert_eq!(apply_markdown_rules("a --> b", &rules), "a → b");
    }

    #[test]
    fn hook_outcome_passes_continues_and_vetoes_in_order() {
        assert_eq!(
            parse_hook_outcome(&json!(true)),
            PluginHookOutcome::Continue
        );
        assert_eq!(
            parse_hook_outcome(&json!(false)),
            PluginHookOutcome::Veto {
                reason: "plugin veto".to_string()
            }
        );
        assert_eq!(
            parse_hook_outcome(&json!({"action": "continue"})),
            PluginHookOutcome::Continue
        );
        assert_eq!(
            parse_hook_outcome(&json!({"action": "veto", "reason": "no"})),
            PluginHookOutcome::Veto {
                reason: "no".to_string()
            }
        );
        assert_eq!(
            parse_hook_outcome(&json!({"action": "replace", "summaries": [1]})),
            PluginHookOutcome::Replace {
                summaries: json!([1])
            }
        );
        assert_eq!(
            parse_hook_outcome(&json!(null)),
            PluginHookOutcome::Continue
        );
    }

    fn integration_backend(name: &str) -> PluginIntegrationBackend {
        PluginIntegrationBackend {
            name: name.to_string(),
            description: None,
            transport: PluginIntegrationTransport::Endpoint {
                url: "https://tools.example.com".to_string(),
            },
            tool_prefix: String::new(),
            allowed_tools: Vec::new(),
            timeout_ms: DEFAULT_INTEGRATION_TIMEOUT_MS,
            risk_level: None,
        }
    }

    #[test]
    fn integration_backend_accepts_a_routable_declaration() {
        let backend = integration_backend("jira");
        assert!(backend.validate().is_ok());
        assert_eq!(backend.effective_prefix(), "jira_");
        let mut prefixed = integration_backend("jira");
        prefixed.tool_prefix = "ext:".to_string();
        assert_eq!(prefixed.effective_prefix(), "ext:");
    }

    #[test]
    fn integration_backend_rejects_unroutable_declarations() {
        let bad = integration_backend("has space");
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.transport = PluginIntegrationTransport::Subprocess {
            command: String::new(),
            args: Vec::new(),
        };
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.transport = PluginIntegrationTransport::Subprocess {
            command: "run this".to_string(),
            args: Vec::new(),
        };
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.transport = PluginIntegrationTransport::Endpoint {
            url: "no-scheme".to_string(),
        };
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.timeout_ms = 0;
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.allowed_tools = vec!["  ".to_string()];
        assert!(bad.validate().is_err());
        let mut bad = integration_backend("jira");
        bad.risk_level = Some("mcp".to_string());
        assert!(bad.validate().is_err());
        let mut ok = integration_backend("jira");
        ok.transport = PluginIntegrationTransport::Subprocess {
            command: "ext-bridge".to_string(),
            args: vec!["serve".to_string()],
        };
        ok.risk_level = Some("read_only".to_string());
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn integration_backend_scopes_tools_by_prefix_and_allowlist() {
        let backend = integration_backend("jira");
        let owned = vec![
            "jira_issue".to_string(),
            "jira_search".to_string(),
            "other_tool".to_string(),
        ];
        assert!(backend.is_tool_in_scope("jira_issue"));
        assert!(!backend.is_tool_in_scope("other_tool"));
        assert_eq!(backend.scoped_tools(&owned).len(), 2);
        assert!(backend.allowlist_misses(&owned).is_empty());
        assert!(backend.out_of_scope_prefixed(&owned).is_empty());

        let mut scoped = integration_backend("jira");
        scoped.allowed_tools = vec!["jira_issue".to_string(), "jira_missing".to_string()];
        assert!(scoped.is_tool_in_scope("jira_issue"));
        assert!(!scoped.is_tool_in_scope("jira_search"));
        assert_eq!(scoped.scoped_tools(&owned), vec!["jira_issue".to_string()]);
        assert_eq!(
            scoped.allowlist_misses(&owned),
            vec!["jira_missing".to_string()]
        );
        assert_eq!(
            scoped.out_of_scope_prefixed(&owned),
            vec!["jira_search".to_string()]
        );
    }
}
