/// Configuration processors: pure functions for validation, transformation,
/// merging, and parameter substitution. This is the single source of truth
/// for config semantics, used by wf-api (save paths), wf-workflow (graph
/// validation), and wf-resource (custom resource registration).
///
/// ## Module overview
///
/// - `infrastructure` — `merge_*_with_defaults` for storage/metrics/output/sandbox
/// - `limits` — merge/validate agent/workflow resource limits
/// - `llm_profile` — validate/transform LLM profiles
/// - `decision_profile` — validate/transform decision profiles
/// - `workflow` — validate workflow definitions, transform nodes/edges
/// - `node_config` — validate per-node-type config (LLM, Script, Variable, Route, Fork, Join, etc.)
/// - `agent_loop` — validate/transform agent definitions
/// - `hook` — validate hook configs (HookPointConfig, AgentHookConfig)
/// - `checkpoint` — merge/validate checkpoint policies
/// - `file_checkpoint` — merge/validate file checkpoint configs
/// - `file_scope` — merge/validate/expand execution file scopes
/// - `node_template` — validate/transform node templates
/// - `network` — validate/transform network search backends
/// - `presets` — merge presets with defaults
/// - `retention` — merge/validate execution history cleanup policy
/// - `sandbox_global` — validate/transform global sandbox configs
/// - `script` — validate script executor configs
/// - `script_flow` — validate/transform script flows
/// - `script_interactive` — validate/transform interactive script configs
/// - `substitute` — `{{parameters.*}}` substitution in any serializable struct
/// - `trigger` — validate/transform trigger templates
/// - `prompt` — validate/merge/transform prompt templates
/// - `resources` — validate the `resources.toml` custom resource source
pub mod agent_loop;
pub mod checkpoint;
pub mod decision_profile;
pub mod file_checkpoint;
pub mod file_scope;
pub mod hook;
pub mod infrastructure;
pub mod limits;
pub mod llm_auth;
pub mod llm_profile;
pub mod network;
pub mod node_config;
pub mod node_template;
pub mod presets;
pub mod prompt;
pub mod resources;
pub mod retention;
pub mod sandbox_global;
pub mod script;
pub mod script_flow;
pub mod script_interactive;
pub mod substitute;
pub mod tool_list;
pub mod tools;
pub mod trigger;
pub mod workflow;
