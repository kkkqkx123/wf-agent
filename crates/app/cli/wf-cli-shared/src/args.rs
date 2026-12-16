//! Command line argument parsing (clap derive).

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::display::MarkdownMode;
use crate::output::OutputFormat;

pub use crate::args_agent_loop::AgentLoopSub;
pub use crate::args_checkpoint::{ApprovalSub, CheckpointDomain, CheckpointSub};
pub use crate::args_entity::{MessageSub, SkillSub, TaskSub, VariableSub};
pub use crate::args_execution::ExecutionSub;
pub use crate::args_llm::{
    LlmAuthSub, LlmProbeSub, LlmProfileSub, LlmProviderSub, LlmProxySub, LlmTemplateSub,
};
pub use crate::args_observe::{AnalysisSub, AuditSub, EventSub, MetricsSub};
pub use crate::args_rag::{RagSourceSub, RagSub};
pub use crate::args_remote::RemoteSub;
pub use crate::args_tooling::{ScriptSub, TemplateSub, TemplateVersionSub, ToolSub, TriggerSub};
pub use crate::args_workflow::{WorkflowSub, WorkflowVersionSub};

/// wf-agent command line interface: headless run, mini and full TUI modes.
///
/// Interactive forms (mini / full TUI) are entered with no subcommand; the
/// `run` subcommand executes a single headless agent session.
#[derive(Debug, Clone, Parser)]
#[command(name = "wf", version, about, propagate_version = true)]
pub struct Cli {
    /// Enter the full-screen TUI (alt-screen; requires a TTY).
    #[arg(long)]
    pub tui: bool,
    /// Force headless mode even when stdout is a TTY (no interactive UI).
    #[arg(long)]
    pub no_tui: bool,
    /// Output format for command and run output.
    #[arg(long, short = 'o', value_enum, global = true, default_value_t = OutputFormat::Text)]
    pub output: OutputFormat,
    /// Also tee rendered command output into this file (any mode). This is
    /// output capture, not runtime tracing logs.
    #[arg(long, global = true)]
    pub log: Option<PathBuf>,
    /// Disable ANSI colors in text output.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Agent definition id for interactive sessions (defaults to the primary
    /// agent). Headless runs use `wf run --agent` instead.
    #[arg(long)]
    pub agent: Option<String>,
    /// LLM profile id for interactive sessions (defaults to `default`).
    /// Headless runs use `wf run --model` instead.
    #[arg(long)]
    pub model: Option<String>,
    /// Session id to resume in the interactive form.
    #[arg(long)]
    pub session: Option<String>,
    /// Resume the most recent session in an interactive form.
    #[arg(long)]
    pub resume: bool,
    /// Execution timeout in milliseconds (server-side run budget).
    #[arg(long, global = true)]
    pub timeout: Option<u64>,
    /// Mini prompt history file path. Overrides the default state-dir file
    /// and `WF_MINI_HISTORY_FILE`. Mini only; ignored by other forms.
    #[arg(long, global = true)]
    pub history_file: Option<std::path::PathBuf>,
    /// Disable mini prompt history persistence. Mini only.
    #[arg(long, global = true)]
    pub no_history: bool,
    /// Assistant markdown presentation on stdout. Mini only; ignored by
    /// other forms. Overrides `WF_MINI_MARKDOWN` and the config file.
    #[arg(long, value_enum, global = true)]
    pub markdown: Option<MarkdownMode>,
    /// Suppress reasoning deltas on stderr. Mini and `wf run` share this
    /// switch; the full TUI ignores it and uses `[rendering] show_thinking`.
    /// Reads `WF_REASONING` (`on` shows, `off` hides) with the same meaning.
    #[arg(long = "no-reasoning", global = true)]
    pub no_reasoning: bool,
    /// Suppress usage lines on stderr. Mini and `wf run` share this switch;
    /// the full TUI ignores it and uses `[footer_segments] usage`.
    /// Reads `WF_USAGE` (`on` shows, `off` hides) with the same meaning.
    #[arg(long = "no-usage", global = true)]
    pub no_usage: bool,
    /// Suppress successful tool lifecycle lines on stderr (failures
    /// still show). Mini and `wf run` share this switch; the full
    /// TUI ignores it and uses `[tool_output] enabled`.
    /// Reads `WF_QUIET_TOOLS` (`on` quiets, `off` shows) with the same meaning.
    #[arg(long = "quiet-tools", global = true)]
    pub quiet_tools: bool,
    /// Tool output detail for mini (`low`, `medium`, `high`). Mini only;
    /// ignored by other forms. Overrides `WF_MINI_TOOL_DETAIL` and the
    /// `[tool_output]` config section.
    #[arg(long = "tool-detail", value_name = "LEVEL", global = true)]
    pub tool_detail: Option<String>,
    /// Remote server base URL (full HTTP/HTTPS URL, e.g. http://localhost:3000).
    /// Overrides WF_REMOTE env. Registered `wf remote` host names are not
    /// accepted here; pass their tunnel URL or set WF_REMOTE_TUNNEL_PORT.
    #[arg(long, global = true)]
    pub remote: Option<String>,
    /// API key for remote server (x-api-key header). Also reads WF_API_KEY env.
    #[arg(long, global = true)]
    pub api_key: Option<String>,
    /// Skip backend affinity verification (the project-identity check
    /// against the server). Use when the server intentionally serves a
    /// different checkout without shared version-control metadata.
    #[arg(long = "no-affinity-check", global = true)]
    pub no_affinity_check: bool,
    /// Skip interactive confirmation prompts for destructive operations.
    /// Also implied when stdin is not a TTY (scripted/CI mode).
    #[arg(long, global = true)]
    pub yes: bool,
    /// Structured agent context as a JSON object (agent turns only).
    /// Global so headless, mini and TUI share one flag; interactive forms
    /// seed their session context from it.
    #[arg(long, global = true, value_name = "JSON")]
    pub context: Option<String>,
    /// Read structured agent context from a JSON file holding an object;
    /// merged under `--context` (agent turns only). Global for all forms.
    #[arg(long = "context-file", global = true, value_name = "PATH")]
    pub context_file: Option<std::path::PathBuf>,
    /// Business directory the session runs in. Wins over `WF_DIRECTORY`
    /// and the process working directory; every request announces it as
    /// `x-wf-directory` so multi-directory servers isolate sessions.
    #[arg(long, global = true, value_name = "DIR")]
    pub directory: Option<std::path::PathBuf>,
    /// Positional business directory for interactive forms (no
    /// subcommand). Same meaning as `--directory`; the two are mutually
    /// exclusive and the positional form is rejected with subcommands.
    #[arg(value_name = "DIRECTORY")]
    pub directory_arg: Option<std::path::PathBuf>,
    /// Subcommand; absent selects an interactive form.
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// Validate cross-option compatibility; returns an error message on
    /// invalid combinations.
    pub fn validate(&self) -> Result<(), String> {
        if self.command.is_some() && self.tui {
            return Err("--tui cannot be combined with a subcommand".to_string());
        }
        if self.no_tui && self.tui {
            return Err("--no-tui conflicts with --tui".to_string());
        }
        if self.session.is_some() && self.resume {
            return Err("--session and --resume are mutually exclusive".to_string());
        }
        // Interactive-only options must not leak into subcommands (the run
        // subcommand has its own --agent/--model).
        if self.command.is_some() {
            if self.session.is_some() || self.resume {
                return Err(
                    "--session/--resume require an interactive form (no subcommand)".to_string(),
                );
            }
            if self.agent.is_some() || self.model.is_some() {
                return Err(
                    "--agent/--model apply to interactive forms; use `wf run --agent/--model`"
                        .to_string(),
                );
            }
        }
        // --no-tui forces headless even on a TTY; the interactive options
        // would be silently ignored, so reject the combination up front.
        if self.no_tui && (self.session.is_some() || self.resume) {
            return Err(
                "--session/--resume require an interactive form (--no-tui forces headless)"
                    .to_string(),
            );
        }
        if self.history_file.is_some() && self.no_history {
            return Err("--history-file and --no-history are mutually exclusive".to_string());
        }
        if self.directory.is_some() && self.directory_arg.is_some() {
            return Err(
                "--directory and the positional DIRECTORY are mutually exclusive".to_string(),
            );
        }
        if self.command.is_some() && self.directory_arg.is_some() {
            return Err("the positional DIRECTORY applies to interactive forms; use --directory with subcommands".to_string());
        }
        if let Some(dir) = self.directory.as_ref().or(self.directory_arg.as_ref()) {
            if dir.as_os_str().is_empty() {
                return Err("directory must not be empty".to_string());
            }
        }
        if let Some(timeout) = self.timeout {
            if timeout == 0 {
                return Err("--timeout must be greater than 0".to_string());
            }
        }
        if let Some(Command::Run {
            workflow,
            thinking,
            input,
            input_file,
            vars,
            prompt,
            image,
            image_urls,
            image_detail,
            attach,
            interactive,
            approval_timeout,
            assume_yes,
            worktree,
            background,
            ..
        }) = &self.command
        {
            if (input.is_some() || input_file.is_some() || !vars.is_empty()) && workflow.is_none() {
                return Err("--input/--input-file/--var require --workflow".to_string());
            }
            if let Some(level) = thinking {
                if workflow.is_some() {
                    return Err("--thinking applies to agent turns, not --workflow".to_string());
                }
                if crate::turn::parse_thinking_level_arg(level).is_none() {
                    return Err(format!(
                        "invalid --thinking '{level}': expected none, minimal, low, medium, high, xhigh or max (off aliases none)"
                    ));
                }
            }
            if (!image.is_empty() || !image_urls.is_empty()) && workflow.is_some() {
                return Err("--image/--image-url apply to agent turns, not --workflow".to_string());
            }
            if !attach.is_empty() && workflow.is_some() {
                return Err("--attach applies to agent turns, not --workflow".to_string());
            }
            if let Some(detail) = image_detail.as_deref() {
                crate::turn::parse_image_detail_arg(Some(detail))?;
            }
            for url in image_urls {
                if !crate::turn::is_remote_image_spec(url) {
                    return Err(format!(
                        "invalid --image-url '{url}': use https, http or data"
                    ));
                }
            }
            if (self.context.is_some() || self.context_file.is_some()) && workflow.is_some() {
                return Err(
                    "--context/--context-file apply to agent turns, not --workflow".to_string(),
                );
            }
            for var in vars {
                crate::turn::parse_workflow_var_arg(var)?;
            }
            if workflow.is_some() && prompt.is_some() {
                return Err(
                    "positional prompt cannot be combined with --workflow; use --input for workflow input"
                        .to_string(),
                );
            }
            if *interactive && *assume_yes {
                return Err("--interactive and --assume-yes are mutually exclusive".to_string());
            }
            if *background && workflow.is_none() {
                return Err("--background requires --workflow".to_string());
            }
            if *background && *interactive {
                return Err("--background and --interactive are mutually exclusive".to_string());
            }
            if *background && approval_timeout.is_some() {
                return Err("--approval-timeout requires --interactive".to_string());
            }
            if self.no_reasoning {
                if let Some(Command::Run { show_reasoning, .. }) = &self.command {
                    if *show_reasoning {
                        return Err("--show-reasoning and --no-reasoning are mutually exclusive"
                            .to_string());
                    }
                }
            }
            if self.no_usage {
                if let Some(Command::Run { show_usage, .. }) = &self.command {
                    if *show_usage {
                        return Err(
                            "--show-usage and --no-usage are mutually exclusive".to_string()
                        );
                    }
                }
            }
            if let Some(secs) = approval_timeout {
                if *secs == 0 {
                    return Err("--approval-timeout must be greater than 0".to_string());
                }
                if !interactive {
                    return Err("--approval-timeout requires --interactive".to_string());
                }
            }
            if let Some(input_str) = input {
                crate::turn::parse_workflow_input(Some(input_str))?;
            }
            if let Some(context_str) = self.context.as_deref() {
                crate::turn::parse_agent_context(Some(context_str), None)?;
            }
            if let Some(name) = worktree {
                if workflow.is_some() {
                    return Err(
                        "--worktree starts an agent session; it cannot be combined with --workflow"
                            .to_string(),
                    );
                }
                let trimmed = name.trim();
                if !trimmed.is_empty()
                    && (trimmed.contains('/')
                        || trimmed.contains('\\')
                        || trimmed == "."
                        || trimmed == "..")
                {
                    return Err(format!(
                        "invalid --worktree name '{name}': use a plain directory name"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Whether the CLI invocation is a headless subcommand that should bypass
/// any TUI mode entirely.
///
/// Single source of truth for headless detection: every `Command` variant
/// is headless by definition (a subcommand never enters an interactive
/// form). `Command::is_headless` carries the per-variant answer so the
/// free function cannot drift from the enum.
pub fn is_headless_command(cli: &Cli) -> bool {
    cli.command.as_ref().is_some_and(|c| c.is_headless())
}

impl Command {
    /// All current subcommands run headless (no interactive form).
    /// Keep this as the single per-variant source; `is_headless_command`
    /// delegates here so new variants cannot be forgotten in one place.
    pub fn is_headless(&self) -> bool {
        true
    }

    /// Management / diagnostic surface vs the single-session `run` form.
    /// `Run`, `DebugMode` and `DebugTerminal` are session/diagnostic
    /// forms; everything else is a management subcommand dispatched
    /// before mode resolution.
    pub fn is_management_command(&self) -> bool {
        !matches!(
            self,
            Command::Run { .. } | Command::DebugMode | Command::DebugTerminal { .. }
        )
    }
}

/// Subcommands (headless, non-interactive management surface).
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Run a single headless agent session and exit.
    ///
    /// The prompt is taken from the positional argument; when absent and
    /// stdin is not a TTY, the full stdin content is used as the prompt.
    Run {
        /// Prompt to execute.
        #[arg(value_name = "PROMPT")]
        prompt: Option<String>,
        /// Agent definition id to run (defaults to the primary agent).
        #[arg(long)]
        agent: Option<String>,
        /// LLM profile id to run against (defaults to `default`).
        #[arg(long)]
        model: Option<String>,
        /// Thinking level for the agent turn (none, minimal, low, medium,
        /// high, xhigh or max; `off` aliases none). Merged over the
        /// profile generation per run. Agent turns only.
        #[arg(long)]
        thinking: Option<String>,
        /// Pre-authorize tools or commands whose name starts with this
        /// prefix (repeatable, e.g. --approve-prefix git).
        #[arg(long = "approve-prefix", value_name = "PREFIX")]
        approve_prefixes: Vec<String>,
        /// Answer tool approvals and follow-up questions from stdin: each
        /// prompt renders a `? ...` line to stderr and consumes one stdin
        /// line. Requires a positional prompt so stdin stays free for
        /// answers; stdout keeps pure business output.
        #[arg(long)]
        interactive: bool,
        /// Wait bound in seconds for one stdin answer line with
        /// `--interactive` (default 120); expiry denies approvals and
        /// cancels follow-up answers.
        #[arg(long = "approval-timeout", value_name = "SECS")]
        approval_timeout: Option<u64>,
        /// Approve every routed tool call without prompting (unattended
        /// runs with no human on the line).
        #[arg(long = "assume-yes", short = 'y')]
        assume_yes: bool,
        /// Show reasoning deltas on stderr (opt-in diagnostics for `wf run`,
        /// default hidden). Mutually exclusive with the global `--no-reasoning`.
        /// Reads `WF_REASONING` (`on` shows, `off` hides) with the same meaning.
        #[arg(long = "show-reasoning")]
        show_reasoning: bool,
        /// Show usage lines on stderr (opt-in diagnostics for `wf run`,
        /// default hidden). Mutually exclusive with the global `--no-usage`.
        /// Reads `WF_USAGE` (`on` shows, `off` hides) with the same meaning.
        #[arg(long = "show-usage")]
        show_usage: bool,
        /// Return the execution id immediately through the server background
        /// endpoint and exit instead of streaming progress (requires
        /// --workflow). Follow up with `execution watch` or
        /// `execution logs --follow` for the terminal result.
        #[arg(long)]
        background: bool,
        /// Workflow id to execute instead of an agent turn.
        #[arg(long)]
        workflow: Option<String>,
        /// Workflow input as JSON (requires --workflow).
        #[arg(long)]
        input: Option<String>,
        /// Workflow input from a JSON file holding an object
        /// (requires --workflow); merged under `--input`.
        #[arg(long = "input-file", value_name = "PATH")]
        input_file: Option<std::path::PathBuf>,
        /// One workflow variable assignment `KEY=VALUE` (requires
        /// --workflow, repeatable); merged over `--input-file` and
        /// `--input` with the highest priority. Values parse as JSON when
        /// possible and fall back to plain strings.
        #[arg(long = "var", value_name = "KEY=VALUE")]
        vars: Vec<String>,
        /// Image file to attach to the turn (repeatable, agent turns only).
        /// The file must use a served image format; its bytes travel inline
        /// as a structured payload, never as prompt text. Text files are
        /// referenced through `@file:` mentions instead.
        #[arg(long = "image", value_name = "PATH")]
        image: Vec<std::path::PathBuf>,
        /// Remote image address to attach (repeatable, agent turns only).
        /// Accepts `https://`, `http://` or `data:` URLs; travels verbatim
        /// in the structured payload and merges with `--image` under one
        /// limit check. Text files are referenced via `@file:` instead.
        #[arg(long = "image-url", value_name = "URL")]
        image_urls: Vec<String>,
        /// Text file to attach to the turn (repeatable, agent turns only).
        /// Files read as UTF-8 text and travel in the structured attachment
        /// channel; oversized files truncate with an explicit marker.
        /// Binary files are rejected; send images via `--image` instead.
        #[arg(long = "attach", value_name = "PATH")]
        attach: Vec<std::path::PathBuf>,
        /// Render detail hint applied to every image of the turn
        /// (`auto` / `low` / `high` / `original`); empty means provider default.
        #[arg(long = "image-detail", value_name = "DETAIL")]
        image_detail: Option<String>,
        /// Remote server base URL for this run (full HTTP/HTTPS URL;
        /// overrides --remote / WF_REMOTE).
        #[arg(long)]
        remote: Option<String>,
        /// Start the session in a new git worktree of the current project,
        /// keeping the caller subfolder when the worktree has it. An
        /// optional name picks the worktree directory; absent means an
        /// auto-generated one. Agent turns only; rejected with --workflow.
        #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "")]
        worktree: Option<String>,
    },
    /// Print resolved CLI mode / output routing (diagnostics).
    DebugMode,
    /// Terminal facility probe: guard enter/restore,
    /// `with_restored` external command, theme detection (diagnostics).
    DebugTerminal {
        /// Also exercise the alternate screen (full-TUI mode set).
        #[arg(long)]
        alt_screen: bool,
        /// Command to run inside the `with_restored` window (default:
        /// `$EDITOR`, or `true` when unset).
        #[arg(long)]
        exec: Option<String>,
    },
    /// Workflow management commands.
    Workflow {
        #[command(subcommand)]
        sub: WorkflowSub,
    },
    /// Execution management commands.
    Execution {
        #[command(subcommand)]
        sub: ExecutionSub,
    },
    /// Detached agent-loop run commands (background dispatch / attach).
    #[command(name = "agent-loop")]
    AgentLoop {
        #[command(subcommand)]
        sub: AgentLoopSub,
    },
    /// LLM profile management commands.
    #[command(name = "llm-profile")]
    LlmProfile {
        #[command(subcommand)]
        sub: LlmProfileSub,
    },
    /// LLM provider management commands (connection templates + discovery).
    #[command(name = "llm-provider")]
    LlmProvider {
        #[command(subcommand)]
        sub: LlmProviderSub,
    },
    /// LLM authentication: login, logout and status.
    #[command(name = "llm")]
    Llm {
        #[command(subcommand)]
        sub: LlmAuthSub,
    },
    /// Proxy credential management (passwords stay in the credential store).
    #[command(name = "llm-proxy")]
    LlmProxy {
        #[command(subcommand)]
        sub: LlmProxySub,
    },
    /// API debug console: send a request, inspect the raw response, run
    /// assertions, or sweep a model matrix.
    #[command(name = "llm-probe")]
    LlmProbe {
        #[command(subcommand)]
        sub: LlmProbeSub,
    },
    /// Skill management commands.
    Skill {
        #[command(subcommand)]
        sub: SkillSub,
    },
    /// Unified cross-resource search.
    Search {
        /// Search query string.
        #[arg(value_name = "QUERY")]
        query: String,
        /// Limit total results.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// Knowledge-base retrieval and source management.
    Rag {
        #[command(subcommand)]
        sub: RagSub,
    },
    /// Query execution records with filtering and pagination.
    Query {
        /// Filter by status (e.g. completed, failed, running).
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        /// Filter by workflow id.
        #[arg(long, value_name = "ID")]
        workflow_id: Option<String>,
        /// Maximum number of records (default 100).
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
        /// Sort field.
        #[arg(long, value_name = "FIELD")]
        sort: Option<String>,
        /// Sort descending.
        #[arg(long)]
        desc: bool,
        /// Offset.
        #[arg(long, value_name = "N")]
        offset: Option<usize>,
        /// Aggregation (count, sum:field, avg:field, min:field, max:field, group_by:field).
        #[arg(long, value_name = "OP")]
        aggregate: Option<String>,
        /// Export format (json, csv, xml).
        #[arg(long, value_name = "FORMAT")]
        export: Option<String>,
        /// Advanced filter expression (field operator value, e.g. 'status eq completed').
        #[arg(long, value_name = "EXPR")]
        filter: Option<String>,
    },
    /// Checkpoint management.
    Checkpoint {
        #[command(subcommand)]
        sub: CheckpointSub,
    },
    /// Audit management.
    Audit {
        #[command(subcommand)]
        sub: AuditSub,
    },
    /// Event management.
    Event {
        #[command(subcommand)]
        sub: EventSub,
    },
    /// Variable management.
    Variable {
        #[command(subcommand)]
        sub: VariableSub,
    },
    /// Message management.
    Message {
        #[command(subcommand)]
        sub: MessageSub,
    },
    /// Tool management.
    Tool {
        #[command(subcommand)]
        sub: ToolSub,
    },
    /// Script management.
    Script {
        #[command(subcommand)]
        sub: ScriptSub,
    },
    /// Template management.
    Template {
        #[command(subcommand)]
        sub: TemplateSub,
    },
    /// Trigger management (templates + execution ledger).
    Trigger {
        #[command(subcommand)]
        sub: TriggerSub,
    },
    /// Approval management.
    Approval {
        #[command(subcommand)]
        sub: ApprovalSub,
    },
    /// Task management.
    Task {
        #[command(subcommand)]
        sub: TaskSub,
    },
    /// Metrics management.
    Metrics {
        #[command(subcommand)]
        sub: MetricsSub,
    },
    /// Analysis management.
    Analysis {
        #[command(subcommand)]
        sub: AnalysisSub,
    },
    /// Show storage health.
    Health,
    /// Show full diagnostics.
    Diagnostics,
    /// External-integration status and code-context maintenance.
    Integration {
        #[command(subcommand)]
        sub: IntegrationSub,
    },
    /// Show the resolved workspace: which directory this invocation runs
    /// in, where it came from, and what the server allows and caches.
    Directories,
    /// TUI display config backup (`tui.toml` only; keymap and theme files
    /// are out of scope, copy those by hand).
    Config {
        #[command(subcommand)]
        sub: ConfigSub,
    },
    /// Remote host registry and execution bundle pull.
    Remote {
        #[command(subcommand)]
        sub: RemoteSub,
    },
    /// Machine-local TUI plugin approvals (project roots only; global
    /// plugins are trusted on sight and server approvals stay separate).
    Plugin {
        #[command(subcommand)]
        sub: PluginSub,
    },
}

/// External-integration operations over the unified status surface.
#[derive(Debug, Clone, Subcommand)]
pub enum IntegrationSub {
    /// Show the unified integration status report: one row per external
    /// integration with its enablement state, readiness and verdict.
    Status,
    /// Queue a full code-context reindex and print the refreshed verdict.
    Reindex,
    /// Code-context dead-letter operations over failed index files.
    DeadLetters {
        #[command(subcommand)]
        sub: DeadLettersSub,
    },
}

/// Code-context dead-letter operations.
#[derive(Debug, Clone, Subcommand)]
pub enum DeadLettersSub {
    /// List dead-lettered files with their failed modules.
    List,
    /// Retry dead letters. Without `--file` every pending candidate retries.
    Retry {
        /// Recorded file path to retry (repeatable); omit to retry all.
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
    },
    /// Acknowledge one dead-lettered file: retry passes stop touching it.
    /// This is the operator accepting a failure, not a repair.
    Acknowledge {
        /// Recorded file path to acknowledge.
        #[arg(long = "file", value_name = "PATH")]
        file: String,
        /// Restrict the acknowledgement to one module (relation / summary /
        /// embedding / bm25 / export); omit for every module.
        #[arg(long, value_name = "NAME")]
        module: Option<String>,
    },
}

/// Machine-local plugin operations.
#[derive(Debug, Clone, Subcommand)]
pub enum PluginSub {
    /// Show the pending project plugin directory fingerprint and whether
    /// it is approved. A changed manifest invalidates the approval.
    Status {
        /// Project plugin directory (default: `./.wf/tui-plugins`).
        #[arg(long = "dir", value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Approve one project plugin directory at its current fingerprint.
    /// The fingerprint summary prints first; confirmation writes the
    /// machine-local approval record (`tui-plugin-approvals.json`).
    /// Tampering with any manifest invalidates the approval.
    Approve {
        /// Project plugin directory (default: `./.wf/tui-plugins`).
        #[arg(long = "dir", value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Write without asking for confirmation.
        #[arg(long = "yes", short = 'y')]
        yes: bool,
    },
}

/// TUI display config backup operations.
#[derive(Debug, Clone, Subcommand)]
pub enum ConfigSub {
    /// Export the live `tui.toml` to `dest`. A missing source exports
    /// defaults so backup never fails on a fresh machine.
    Export {
        /// Destination file path.
        #[arg(value_name = "DEST")]
        dest: PathBuf,
    },
    /// Import `src` over the live `tui.toml`. A malformed source is
    /// rejected and the live file is left untouched.
    Import {
        /// Source backup file path.
        #[arg(value_name = "SRC")]
        src: PathBuf,
    },
}

#[cfg(test)]
mod test;
