//! wf-cli-shared: headless and shared logic for wf-cli targets.
//!
//! This crate contains the CLI argument parsing, output formatting, server
//! connection, session runner, and all management subcommand handlers. Every
//! command and session talks to a running `wf-server` over HTTP through
//! `wf-client`; there is no embedded runtime. It has zero TUI/ratatui
//! dependencies, enabling lightweight compilation targets (headless)
//! without pulling in the full TUI dependency tree.

pub mod app_config;
pub mod args;
pub mod args_acp;
pub mod args_agent_loop;
pub mod args_checkpoint;
pub mod args_entity;
pub mod args_execution;
pub mod args_llm;
pub mod args_mcp;
pub mod args_observe;
pub mod args_rag;
pub mod args_remote;
pub mod args_tooling;
pub mod args_update;
pub mod args_workflow;
pub mod backends;
pub mod cmd;
pub mod connection;
pub mod display;
pub mod edit_lease;
pub mod error;
pub mod local_plugins;
pub mod mode;
pub mod notify;
pub mod output;
pub mod paste_paths;
pub mod paths;
pub mod rag_render;
pub mod recap;
pub mod run;
pub mod run_diag;
pub mod run_interaction;
pub mod run_render;
pub mod run_stream;
pub mod run_summary;
pub mod stdio_prompt;
pub mod transcript;
pub mod turn;
pub mod update;
pub mod workspace;

pub use args::{Cli, Command};
pub use backends::{collect_backend_candidates, probe_backends, BackendCandidate, BackendStatus};
pub use connection::ClientHandle;
pub use error::{exit_with_error, parse_cli_or_exit, CliError, CliResult};
pub use output::{
    HeadlessFileSink, MemorySink, OutputEnvelope, OutputFormat, OutputMessage, TeeSink,
};
pub use run::{DiagWriter, RunIo, RunOptions, RunOutcome};

use crate::mode::{CliMode, ModeResolver, ResolvedMode};
use crate::output::OutputSink;

/// Shared CLI entry point: resolve the interactive form and dispatch
/// subcommands. For headless-only binaries, use [`run_headless_only`].
pub async fn run(cli: Cli) -> CliResult<()> {
    crate::cmd::render::set_log_file(cli.log.clone());
    // Diagnostics first: single source for headless debug forms so
    // `wf-headless debug-terminal` fails with a clear message instead of
    // falling through to a headless agent session with an empty prompt.
    if matches!(cli.command, Some(Command::DebugMode)) {
        return debug_mode(&cli).await;
    }
    if matches!(cli.command, Some(Command::DebugTerminal { .. })) {
        return Err(CliError::Arguments(
            "debug-terminal requires the full TUI build; use the `wf` binary".to_string(),
        ));
    }
    match &cli.command {
        Some(Command::Workflow { sub }) => {
            return cmd::workflow::run(&cli, sub).await;
        }
        Some(Command::Execution { sub }) => {
            return cmd::execution::run(&cli, sub).await;
        }
        Some(Command::AgentLoop { sub }) => {
            return cmd::agent_loop::run(&cli, sub).await;
        }
        Some(Command::LlmProfile { sub }) => {
            return cmd::llm::run(&cli, sub).await;
        }
        Some(Command::LlmProvider { sub }) => {
            return cmd::llm::run_provider(&cli, sub).await;
        }
        Some(Command::Llm { sub }) => {
            return cmd::llm::run_auth(&cli, sub).await;
        }
        Some(Command::LlmProxy { sub }) => {
            return cmd::llm::run_proxy(&cli, sub).await;
        }
        Some(Command::LlmProbe { sub }) => {
            return cmd::llm::run_probe(&cli, sub).await;
        }
        Some(Command::Acp { sub }) => {
            return cmd::acp::run(&cli, sub).await;
        }
        Some(Command::Skill { sub }) => {
            return cmd::skill::run(&cli, sub).await;
        }
        Some(Command::Search { query, limit }) => {
            return cmd::search::run(&cli, query, *limit).await;
        }
        Some(Command::Rag { sub }) => {
            return cmd::rag::run(&cli, sub).await;
        }
        Some(Command::Query {
            status,
            workflow_id,
            limit,
            sort,
            desc,
            offset,
            aggregate,
            export,
            filter,
        }) => {
            return cmd::query::run(
                &cli,
                cmd::query::QueryOptions {
                    status: status.as_deref(),
                    workflow_id: workflow_id.as_deref(),
                    limit: *limit,
                    sort: sort.as_deref(),
                    desc: *desc,
                    offset: *offset,
                    aggregate: aggregate.as_deref(),
                    export: export.as_deref(),
                    filter: filter.as_deref(),
                },
            )
            .await;
        }
        Some(Command::Checkpoint { sub }) => {
            return cmd::checkpoint::run(&cli, sub).await;
        }
        Some(Command::Audit { sub }) => {
            return cmd::audit::run(&cli, sub).await;
        }
        Some(Command::Event { sub }) => {
            return cmd::event::run(&cli, sub).await;
        }
        Some(Command::Variable { sub }) => {
            return cmd::variable::run(&cli, sub).await;
        }
        Some(Command::Message { sub }) => {
            return cmd::message::run(&cli, sub).await;
        }
        Some(Command::Mcp { sub }) => {
            return cmd::mcp::run(&cli, sub).await;
        }
        Some(Command::Update { sub }) => {
            return cmd::update::run(&cli, sub).await;
        }
        Some(Command::Tool { sub }) => {
            return cmd::tool::run(&cli, sub).await;
        }
        Some(Command::Script { sub }) => {
            return cmd::script::run(&cli, sub).await;
        }
        Some(Command::Template { sub }) => {
            return cmd::template::run(&cli, sub).await;
        }
        Some(Command::Trigger { sub }) => {
            return cmd::trigger::run(&cli, sub).await;
        }
        Some(Command::Approval { sub }) => {
            return cmd::approval::run(&cli, sub).await;
        }
        Some(Command::Task { sub }) => {
            return cmd::task::run(&cli, sub).await;
        }
        Some(Command::Metrics { sub }) => {
            return cmd::metrics::run(&cli, sub).await;
        }
        Some(Command::Analysis { sub }) => {
            return cmd::analysis::run(&cli, sub).await;
        }
        Some(Command::Health) => {
            return cmd::diagnostics::run_health(&cli).await;
        }
        Some(Command::Integration { sub }) => {
            return cmd::integration::run(&cli, sub).await;
        }
        Some(Command::Config { sub }) => {
            return cmd::config::run(&cli, sub).await;
        }
        Some(Command::Remote { sub }) => {
            return cmd::remote::run(&cli, sub).await;
        }
        Some(Command::Plugin { sub }) => {
            return cmd::plugin::run(&cli, sub).await;
        }
        Some(Command::Diagnostics) => {
            return cmd::diagnostics::run_diagnostics(&cli).await;
        }
        Some(Command::Directories) => {
            return cmd::directories::run(&cli).await;
        }
        _ => {}
    }

    let (stdin_tty, stdout_tty) = mode::real_tty_status();
    let resolved = ModeResolver::resolve(&cli, stdin_tty, stdout_tty)?;

    match resolved.cli_mode {
        CliMode::Run => run_headless(&cli, &resolved, stdout_tty).await,
        CliMode::Tui => {
            // TUI mode is not available in headless-only builds.
            // The full TUI binary (wf-cli) handles this path.
            Err(CliError::Arguments(
                "TUI mode is not supported in this build; use the `wf` binary for full TUI"
                    .to_string(),
            ))
        }
    }
}

/// Headless-only entry point: routes subcommands and headless sessions.
/// Returns error if TUI mode is requested.
pub async fn run_headless_only(cli: Cli) -> CliResult<()> {
    // `run()` already handles `DebugMode` / `DebugTerminal`; keep this as
    // a thin alias so headless detection (`is_headless_command`) and
    // dispatch cannot drift apart.
    run(cli).await
}

/// Build the primary output sink for a CLI invocation: stdout (or the file /
/// pipe target) optionally teed into the `--log` file.
pub fn build_sink(cli: &Cli, stdout_tty: bool) -> CliResult<Box<dyn OutputSink + Send>> {
    let color = crate::display::color_enabled(cli.no_color, stdout_tty);
    let main: Box<dyn OutputSink + Send> = Box::new(HeadlessFileSink::stdout(cli.output, color));
    if let Some(path) = &cli.log {
        let file = HeadlessFileSink::file(path, cli.output, false)?;
        Ok(Box::new(TeeSink::new(vec![main, Box::new(file)])))
    } else {
        Ok(main)
    }
}

/// Resolve an on/off stderr stream for headless runs. Priority is the
/// explicit hide flag, then the explicit show flag, then the environment,
/// then the hidden built-in default. `validate` rejects hide+show pairs
/// up front so the hide-wins branch below never masks a user conflict.
/// Headless keeps the hidden default and reads no config file so piped
/// output stays stable regardless of interactive display preferences.
fn resolve_run_stream(hide_flag: bool, show_flag: bool, env_name: &str) -> bool {
    if hide_flag {
        return false;
    }
    if show_flag {
        return true;
    }
    crate::display::env_toggle(env_name).unwrap_or(false)
}

/// Resolve the headless quiet-tools switch. The explicit flag wins over
/// the environment; anything else means show (failures always show).
fn resolve_run_quiet(hide_flag: bool, env_name: &str) -> bool {
    if hide_flag {
        return true;
    }
    crate::display::env_disable_flag(env_name).unwrap_or(false)
}

/// Headless single-session form (`wf run` / piped stdin / `--no-tui`).
async fn run_headless(cli: &Cli, resolved: &ResolvedMode, stdout_tty: bool) -> CliResult<()> {
    use std::io::IsTerminal;

    let format = cli.output;
    let sink = build_sink(cli, stdout_tty)?;
    let diag_color =
        crate::display::stderr_color_enabled(cli.no_color, std::io::stderr().is_terminal());

    let (
        arg_prompt,
        agent,
        model,
        thinking,
        approve_prefixes,
        workflow,
        input,
        input_file,
        vars,
        image_paths,
        image_urls,
        image_detail,
        attach_paths,
        interactive,
        approval_timeout,
        assume_yes,
        show_reasoning_flag,
        show_usage_flag,
        worktree,
        background,
    ) = match &cli.command {
        Some(Command::Run {
            prompt,
            agent,
            model,
            thinking,
            approve_prefixes,
            workflow,
            input,
            input_file,
            vars,
            image,
            image_urls,
            image_detail,
            attach,
            interactive,
            approval_timeout,
            assume_yes,
            show_reasoning,
            show_usage,
            worktree,
            background,
            remote: _,
        }) => (
            prompt.clone(),
            agent.clone(),
            model.clone(),
            thinking.clone(),
            approve_prefixes.clone(),
            workflow.clone(),
            input.clone(),
            input_file.clone(),
            vars.clone(),
            image.clone(),
            image_urls.clone(),
            image_detail.clone(),
            attach.clone(),
            *interactive,
            *approval_timeout,
            *assume_yes,
            *show_reasoning,
            *show_usage,
            worktree.clone(),
            *background,
        ),
        _ => (
            None,
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
            false,
            None,
            false,
            false,
            false,
            None,
            false,
        ),
    };
    // Stdin doubles as the answer channel with `--interactive`, so it must
    // not have been consumed as the prompt: require a positional prompt
    // whenever stdin is piped.
    if interactive && arg_prompt.is_none() && !std::io::stdin().is_terminal() {
        return Err(CliError::Arguments(
            "--interactive needs a positional prompt when stdin is piped; \
             stdin is reserved for answers"
                .into(),
        ));
    }
    let prompt = resolved
        .stdin_prompt
        .clone()
        .or(arg_prompt)
        .unwrap_or_default();

    let context =
        crate::turn::parse_agent_context(cli.context.as_deref(), cli.context_file.as_deref())
            .map_err(CliError::Arguments)?;
    let detail = crate::turn::parse_image_detail_arg(image_detail.as_deref())
        .map_err(CliError::Arguments)?;
    let images = crate::turn::load_all_user_images(&image_paths, &image_urls, detail)
        .map_err(CliError::Arguments)?;
    let attachments =
        crate::turn::load_user_attachment_specs(&attach_paths).map_err(CliError::Arguments)?;
    let show_reasoning = resolve_run_stream(cli.no_reasoning, show_reasoning_flag, "WF_REASONING");
    let show_usage = resolve_run_stream(cli.no_usage, show_usage_flag, "WF_USAGE");
    let quiet_tools = resolve_run_quiet(cli.quiet_tools, "WF_QUIET_TOOLS");
    let opts = RunOptions {
        prompt,
        images,
        attachments,
        agent_id: agent,
        model,
        thinking,
        approve_prefixes,
        workflow,
        workflow_input: input,
        workflow_input_file: input_file,
        workflow_vars: vars,
        interactive,
        approval_timeout_secs: approval_timeout
            .unwrap_or(crate::stdio_prompt::DEFAULT_APPROVAL_TIMEOUT_SECS),
        assume_yes,
        timeout_ms: cli.timeout,
        context,
        show_reasoning,
        show_usage,
        show_tools: !quiet_tools,
        background,
    };

    // A worktree run relocates before connecting: the new worktree becomes
    // this invocation's workspace, so the client header, local file access
    // and the anchored execution all observe the same directory.
    let owned_cli;
    let cli = match worktree {
        Some(name) => {
            let base = crate::workspace::resolve_workspace_dir(cli).map_err(CliError::Arguments)?;
            let target = crate::workspace::ensure_worktree(
                &base,
                (!name.trim().is_empty()).then_some(name.as_str()),
            )
            .map_err(CliError::Arguments)?;
            eprintln!("worktree {}", target.display());
            owned_cli = Cli {
                directory: Some(target),
                directory_arg: None,
                ..cli.clone()
            };
            &owned_cli
        }
        None => cli,
    };

    let handle = ClientHandle::from_cli(cli).await?;
    let io = RunIo {
        sink,
        diag: std::sync::Arc::new(std::sync::Mutex::new(DiagWriter::stderr(diag_color))),
        format,
    };

    run::run_session(&handle, opts, io).await.map(|_| ())
}

/// Diagnostics for the `debug-mode` subcommand.
pub async fn debug_mode(cli: &Cli) -> CliResult<()> {
    let (stdin_tty, stdout_tty) = mode::real_tty_status();
    let resolved = ModeResolver::resolve(cli, stdin_tty, stdout_tty)?;
    let mut sink = build_sink(cli, stdout_tty)?;

    let data = serde_json::json!({
        "mode": match resolved.cli_mode {
            CliMode::Run => "run",
            CliMode::Tui => "tui",
        },
        "outputFormat": format!("{:?}", cli.output),
        "stdinTty": stdin_tty,
        "stdoutTty": stdout_tty,
        "logFile": cli.log.as_ref().map(|p| p.to_string_lossy().to_string()),
    });
    let envelope = OutputEnvelope::success("debug", data);
    if let Some(line) = envelope.render(cli.output) {
        sink.write_raw(&line)?;
    }
    sink.flush()?;
    Ok(())
}
