//! Slash commands accepted at the prompt.

/// Slash commands accepted at the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    Quit,
    Help,
    Clear,
    New,
    Checkpoints,
    History(Option<String>),
    /// Forget one history entry (`/history rm <n>`), 1-based as listed.
    HistoryRemove(usize),
    /// Forget all history entries (`/history clear`).
    HistoryClear,
    Rerun(Option<usize>),
    Markdown(Option<String>),
    /// Show or switch the LLM profile (`/model [profile_id]`). Bare lists
    /// profiles; a target switches for the next turn.
    Model(Option<String>),
    /// Cycle, show, clear or set the thinking level (`/thinking
    /// [level|show|clear]`). Bare cycles to the next supported level.
    /// Display-only reasoning visibility is `/reasoning`, not this.
    Thinking(Option<String>),
    Reasoning(Option<String>),
    Usage(Option<String>),
    Tools(Option<String>),
    ToolDetail(Option<String>),
    Display,
    Recap,
    /// Trigger one manual compaction of the current agent loop
    /// (`/compact [reason]`). The optional reason is audit-only.
    Compact(Option<String>),
    Steer {
        node: Option<String>,
        text: String,
    },
    Followup {
        node: Option<String>,
        text: String,
    },
    AppendMode {
        node: Option<String>,
        mode: Option<String>,
    },
    ConvertPending {
        node: Option<String>,
    },
    Loops(Option<String>),
    /// List recent server sessions (`/sessions [filter]`), newest first.
    Sessions(Option<String>),
    /// List known backends with reachability (`/servers`), read-only.
    /// Names come from the remote registry, reachability is probed live;
    /// the connection itself never changes here.
    Servers,
    /// Resume a server session (`/resume [id-or-filter]`), replacing the
    /// in-memory transcript. Bare `/resume` picks the latest session.
    Resume(Option<String>),
    /// Rename the current session (`/rename <title>`).
    Rename(Option<String>),
    /// Delete a session (`/delete [id-or-filter]`); bare deletes current.
    Delete(Option<String>),
    /// Show or replace the session-level agent context (`/context`,
    /// `/context clear`, `/context {json}`). Carried on every turn.
    Context(Option<String>),
    /// Set one session-level agent context entry (`/context set KEY VALUE`).
    /// The value parses as JSON when possible and falls back to a plain
    /// string, matching workflow `--var` ergonomics.
    ContextSet {
        key: String,
        value: String,
    },
    /// Remove one session-level agent context entry (`/context remove KEY`,
    /// `/context unset KEY`).
    ContextRemove {
        key: String,
    },
    /// Load the session-level agent context from a JSON file
    /// (`/context-file <path>`), replacing the current map.
    ContextFile(String),
    /// Stage image files for the next turn (`/image <path-or-url>...`); bare
    /// `/image` lists staged images, `/image clear` drops them. Staged
    /// images ride the next prompt as a structured payload. Local paths are
    /// inlined, `https:`/`http:`/`data:` URLs travel verbatim.
    Image(ImageArgs),
    /// Stage text files for the next turn (`/attach <path>...`); bare
    /// `/attach` lists staged files, `/attach clear` drops them. Files read
    /// as UTF-8 text with the same truncation markers as the headless
    /// `--attach` flag and ride the next prompt as a structured payload.
    Attach(AttachArgs),
    /// Show or set the render detail for newly staged images
    /// (`/image-detail [auto|low|high|original|clear]`). Empty shows current.
    ImageDetail(Option<String>),
    /// Plugin-contributed slash command (`/<name> [argument]`). The shell
    /// resolves the name through its plugin registry; execution dispatch
    /// stays server-side through the host command protocol.
    Plugin {
        name: String,
        argument: Option<String>,
    },
}

/// A plugin-contributed slash spelling: bare names without the slash.
/// The shell converts engine snapshots into this shape; matching stays
/// ASCII case-insensitive like the builtin table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSlash {
    pub name: String,
    pub aliases: Vec<String>,
    pub description: String,
    /// Where the entry was declared: local plugins shadow same-name
    /// snapshot entries in the merged registry.
    pub origin: wf_types::cli::CliCommandOrigin,
    /// Applicability condition carried from the snapshot. Screens and
    /// roles stay unevaluated; connection and overlay filter at dispatch.
    pub when: wf_types::cli::CliCommandCondition,
}

impl PluginSlash {
    /// Convert one snapshot command view into a routable slash entry,
    /// re-validating the spelling the same way the engine does. Palette-only
    /// commands (no slash name) and malformed spellings are rejected so
    /// the shell never lists an unroutable command.
    pub fn from_view(
        view: &wf_types::cli::CliCommandView,
        origin: wf_types::cli::CliCommandOrigin,
    ) -> Option<Self> {
        let bare = |name: &str| {
            !name.trim().is_empty()
                && !name.starts_with('/')
                && !name.chars().any(char::is_whitespace)
        };
        let name = view.slash_name.as_deref().filter(|name| bare(name))?;
        if view.slash_aliases.iter().any(|alias| !bare(alias)) {
            return None;
        }
        Some(Self {
            name: name.to_string(),
            aliases: view.slash_aliases.clone(),
            description: view.description.clone(),
            origin,
            when: view.when.clone(),
        })
    }

    /// Connection and overlay part of the applicability condition.
    pub fn matches_connection_overlay(&self, connected: bool, overlay_open: bool) -> bool {
        if self.when.require_connected && !connected {
            return false;
        }
        if self.when.hide_when_overlay && overlay_open {
            return false;
        }
        true
    }
}

/// Arguments of the `/image` staging command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageArgs {
    /// List staged images.
    List,
    /// Drop staged images.
    Clear,
    /// Remove one staged image by 1-based list number.
    Remove(usize),
    /// Stage these paths for the next turn.
    Stage(Vec<String>),
}

/// Arguments of the `/attach` staging command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachArgs {
    /// List staged text files.
    List,
    /// Drop staged text files.
    Clear,
    /// Remove one staged file by 1-based list number.
    Remove(usize),
    /// Stage these paths for the next turn.
    Stage(Vec<String>),
}

/// Parse a single removal target after `rm` or `remove`.
fn parse_remove_target(rest: &[&str]) -> Option<usize> {
    match rest {
        [raw] => raw.parse::<usize>().ok().filter(|index| *index > 0),
        _ => None,
    }
}

/// Split an optional leading `--node <id>` (or `--node=<id>`) flag from
/// the remaining arguments. The flag selects a nested workflow node
/// explicitly; its absence means the session default applies.
fn split_node_flag(args: &[&str]) -> Option<(Option<String>, Vec<String>)> {
    let (node, rest) = match args.first() {
        Some(first) if *first == "--node" => {
            let id = args.get(1)?;
            (Some((*id).to_string()), args.get(2..).unwrap_or(&[]))
        }
        Some(first) => match first.strip_prefix("--node=") {
            Some(id) if !id.is_empty() => (Some(id.to_string()), args.get(1..).unwrap_or(&[])),
            _ => (None, args),
        },
        None => (None, args),
    };
    Some((node, rest.iter().map(|item| (*item).to_string()).collect()))
}

/// Parse a trimmed input line into a slash command, if it is one.
///
/// `/rerun` takes an optional 1-based history number (`/rerun 3`); a
/// malformed variant is plain text, like any other unknown command.
pub fn parse_command(line: &str) -> Option<SlashCommand> {
    let mut tokens = line.split_whitespace();
    match tokens.next()? {
        "/quit" | "/exit" | ":q" if tokens.next().is_none() => Some(SlashCommand::Quit),
        "/help" | "/?" if tokens.next().is_none() => Some(SlashCommand::Help),
        "/clear" if tokens.next().is_none() => Some(SlashCommand::Clear),
        "/new" if tokens.next().is_none() => Some(SlashCommand::New),
        "/checkpoints" if tokens.next().is_none() => Some(SlashCommand::Checkpoints),
        "/history" => {
            let rest: Vec<&str> = tokens.collect();
            match rest.as_slice() {
                [] => Some(SlashCommand::History(None)),
                ["clear"] => Some(SlashCommand::HistoryClear),
                ["rm", raw] | ["remove", raw] => raw
                    .parse::<usize>()
                    .ok()
                    .filter(|number| *number >= 1)
                    .map(SlashCommand::HistoryRemove),
                [prefix] => Some(SlashCommand::History(Some(prefix.to_string()))),
                _ => None,
            }
        }
        "/rerun" => match tokens.next() {
            None => Some(SlashCommand::Rerun(None)),
            Some(number) => match number.parse::<usize>() {
                Ok(n) if n >= 1 && tokens.next().is_none() => Some(SlashCommand::Rerun(Some(n))),
                _ => None,
            },
        },
        "/markdown" => match tokens.next() {
            None => Some(SlashCommand::Markdown(None)),
            Some(mode) if tokens.next().is_none() => {
                Some(SlashCommand::Markdown(Some(mode.to_string())))
            }
            _ => None,
        },
        "/model" => match tokens.next() {
            None => Some(SlashCommand::Model(None)),
            Some(target) if tokens.next().is_none() => {
                Some(SlashCommand::Model(Some(target.to_string())))
            }
            _ => None,
        },
        "/thinking" | "/effort" => match tokens.next() {
            None => Some(SlashCommand::Thinking(None)),
            Some(level) if tokens.next().is_none() => {
                Some(SlashCommand::Thinking(Some(level.to_string())))
            }
            _ => None,
        },
        "/reasoning" => match tokens.next() {
            None => Some(SlashCommand::Reasoning(None)),
            Some(toggle) if tokens.next().is_none() => {
                Some(SlashCommand::Reasoning(Some(toggle.to_string())))
            }
            _ => None,
        },
        "/usage" => match tokens.next() {
            None => Some(SlashCommand::Usage(None)),
            Some(toggle) if tokens.next().is_none() => {
                Some(SlashCommand::Usage(Some(toggle.to_string())))
            }
            _ => None,
        },
        "/tools" => match tokens.next() {
            None => Some(SlashCommand::Tools(None)),
            Some(toggle) if tokens.next().is_none() => {
                Some(SlashCommand::Tools(Some(toggle.to_string())))
            }
            _ => None,
        },
        "/tooldetail" => match tokens.next() {
            None => Some(SlashCommand::ToolDetail(None)),
            Some(level) if tokens.next().is_none() => {
                Some(SlashCommand::ToolDetail(Some(level.to_string())))
            }
            _ => None,
        },
        "/display" if tokens.next().is_none() => Some(SlashCommand::Display),
        "/recap" if tokens.next().is_none() => Some(SlashCommand::Recap),
        "/compact" => {
            let rest: Vec<&str> = tokens.collect();
            let reason = if rest.is_empty() {
                None
            } else {
                Some(rest.join(" "))
            };
            Some(SlashCommand::Compact(reason))
        }
        "/steer" => {
            let args: Vec<&str> = tokens.collect();
            let (node, rest) = split_node_flag(&args)?;
            if rest.is_empty() {
                None
            } else {
                Some(SlashCommand::Steer {
                    node,
                    text: rest.join(" "),
                })
            }
        }
        "/followup" | "/follow-up" => {
            let args: Vec<&str> = tokens.collect();
            let (node, rest) = split_node_flag(&args)?;
            if rest.is_empty() {
                None
            } else {
                Some(SlashCommand::Followup {
                    node,
                    text: rest.join(" "),
                })
            }
        }
        "/append-mode" => {
            let args: Vec<&str> = tokens.collect();
            let (node, rest) = split_node_flag(&args)?;
            match rest.len() {
                0 => Some(SlashCommand::AppendMode { node, mode: None }),
                1 => Some(SlashCommand::AppendMode {
                    node,
                    mode: Some(rest[0].clone()),
                }),
                _ => None,
            }
        }
        "/convert-pending" | "/steer-pending" => {
            let args: Vec<&str> = tokens.collect();
            let (node, rest) = split_node_flag(&args)?;
            if rest.is_empty() {
                Some(SlashCommand::ConvertPending { node })
            } else {
                None
            }
        }
        "/loops" => {
            let args: Vec<&str> = tokens.collect();
            match args.len() {
                0 => Some(SlashCommand::Loops(None)),
                1 => Some(SlashCommand::Loops(Some(args[0].to_string()))),
                _ => None,
            }
        }
        "/sessions" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Sessions(None))
            } else {
                Some(SlashCommand::Sessions(Some(rest.join(" "))))
            }
        }
        "/servers" if tokens.next().is_none() => Some(SlashCommand::Servers),
        "/resume" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Resume(None))
            } else {
                Some(SlashCommand::Resume(Some(rest.join(" "))))
            }
        }
        "/rename" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Rename(None))
            } else {
                Some(SlashCommand::Rename(Some(rest.join(" "))))
            }
        }
        "/delete" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Delete(None))
            } else {
                Some(SlashCommand::Delete(Some(rest.join(" "))))
            }
        }
        "/context" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                return Some(SlashCommand::Context(None));
            }
            match rest[0] {
                "set" if rest.len() >= 3 => Some(SlashCommand::ContextSet {
                    key: rest[1].to_string(),
                    value: rest[2..].join(" "),
                }),
                "remove" | "unset" if rest.len() == 2 => Some(SlashCommand::ContextRemove {
                    key: rest[1].to_string(),
                }),
                // Malformed subcommands stay generic so the session layer
                // reports usage instead of mistaking them for JSON.
                _ => Some(SlashCommand::Context(Some(rest.join(" ")))),
            }
        }
        "/context-file" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.len() == 1 {
                Some(SlashCommand::ContextFile(rest[0].to_string()))
            } else {
                None
            }
        }
        "/image" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Image(ImageArgs::List))
            } else if rest == ["clear"] {
                Some(SlashCommand::Image(ImageArgs::Clear))
            } else if matches!(rest.as_slice(), ["rm", _] | ["remove", _]) {
                parse_remove_target(&rest[1..])
                    .map(|index| SlashCommand::Image(ImageArgs::Remove(index)))
            } else {
                Some(SlashCommand::Image(ImageArgs::Stage(
                    rest.iter().map(|item| (*item).to_string()).collect(),
                )))
            }
        }
        "/image-detail" => {
            let rest: Vec<&str> = tokens.collect();
            match rest.as_slice() {
                [] => Some(SlashCommand::ImageDetail(None)),
                [one] => Some(SlashCommand::ImageDetail(Some((*one).to_string()))),
                _ => None,
            }
        }
        "/attach" => {
            let rest: Vec<&str> = tokens.collect();
            if rest.is_empty() {
                Some(SlashCommand::Attach(AttachArgs::List))
            } else if rest == ["clear"] {
                Some(SlashCommand::Attach(AttachArgs::Clear))
            } else if matches!(rest.as_slice(), ["rm", _] | ["remove", _]) {
                parse_remove_target(&rest[1..])
                    .map(|index| SlashCommand::Attach(AttachArgs::Remove(index)))
            } else {
                Some(SlashCommand::Attach(AttachArgs::Stage(
                    rest.iter().map(|item| (*item).to_string()).collect(),
                )))
            }
        }
        _ => None,
    }
}

/// Parse with plugin slash names merged in: builtins first so the shell
/// keeps its own commands; a plugin name shadowed by a builtin stays
/// unreachable through slash but remains listed under its own id.
pub fn parse_command_with(line: &str, plugins: &[PluginSlash]) -> Option<SlashCommand> {
    if let Some(builtin) = parse_command(line) {
        return Some(builtin);
    }
    let trimmed = line.trim();
    let (word, argument) = match trimmed.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (trimmed, ""),
    };
    let name = word.strip_prefix('/')?;
    if name.is_empty() {
        return None;
    }
    plugins.iter().find(|plugin| {
        plugin.name.eq_ignore_ascii_case(name)
            || plugin
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    })?;
    Some(SlashCommand::Plugin {
        name: name.to_string(),
        argument: (!argument.is_empty()).then(|| argument.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_commands() {
        assert_eq!(parse_command("/quit"), Some(SlashCommand::Quit));
        assert_eq!(parse_command("/exit"), Some(SlashCommand::Quit));
        assert_eq!(parse_command("/help"), Some(SlashCommand::Help));
        assert_eq!(parse_command("/clear"), Some(SlashCommand::Clear));
        assert_eq!(parse_command("/new"), Some(SlashCommand::New));
        assert_eq!(
            parse_command("/checkpoints"),
            Some(SlashCommand::Checkpoints)
        );
        assert_eq!(parse_command("/history"), Some(SlashCommand::History(None)));
        assert_eq!(
            parse_command("/history cargo"),
            Some(SlashCommand::History(Some("cargo".to_string())))
        );
        assert_eq!(parse_command("/history a b"), None);
        assert_eq!(
            parse_command("/history rm 2"),
            Some(SlashCommand::HistoryRemove(2))
        );
        assert_eq!(
            parse_command("/history remove 1"),
            Some(SlashCommand::HistoryRemove(1))
        );
        assert_eq!(
            parse_command("/history clear"),
            Some(SlashCommand::HistoryClear)
        );
        assert_eq!(parse_command("/history rm 0"), None);
        assert_eq!(parse_command("/history rm x"), None);
        assert_eq!(parse_command("/rerun"), Some(SlashCommand::Rerun(None)));
        assert_eq!(
            parse_command("/rerun 3"),
            Some(SlashCommand::Rerun(Some(3)))
        );
        assert_eq!(parse_command("/rerun 0"), None);
        assert_eq!(parse_command("/rerun abc"), None);
        assert_eq!(parse_command("/rerun 1 2"), None);
        assert_eq!(parse_command("/quit now"), None);
        assert_eq!(parse_command("/model"), Some(SlashCommand::Model(None)));
        assert_eq!(
            parse_command("/model fast"),
            Some(SlashCommand::Model(Some("fast".to_string())))
        );
        assert_eq!(parse_command("/model a b"), None);
        assert_eq!(
            parse_command("/thinking"),
            Some(SlashCommand::Thinking(None))
        );
        assert_eq!(
            parse_command("/thinking high"),
            Some(SlashCommand::Thinking(Some("high".to_string())))
        );
        assert_eq!(
            parse_command("/effort off"),
            Some(SlashCommand::Thinking(Some("off".to_string())))
        );
        assert_eq!(parse_command("/thinking a b"), None);
        assert_eq!(parse_command("/recap"), Some(SlashCommand::Recap));
        assert_eq!(parse_command("/recap now"), None);
        assert_eq!(parse_command("/compact"), Some(SlashCommand::Compact(None)));
        assert_eq!(
            parse_command("/compact forced by user"),
            Some(SlashCommand::Compact(Some("forced by user".to_string())))
        );
        assert_eq!(parse_command("/context"), Some(SlashCommand::Context(None)));
        assert_eq!(
            parse_command("/context clear"),
            Some(SlashCommand::Context(Some("clear".to_string())))
        );
        assert_eq!(
            parse_command("/context set city paris"),
            Some(SlashCommand::ContextSet {
                key: "city".to_string(),
                value: "paris".to_string(),
            })
        );
        assert_eq!(
            parse_command("/context set greeting hello world"),
            Some(SlashCommand::ContextSet {
                key: "greeting".to_string(),
                value: "hello world".to_string(),
            })
        );
        assert_eq!(
            parse_command("/context remove city"),
            Some(SlashCommand::ContextRemove {
                key: "city".to_string(),
            })
        );
        assert_eq!(
            parse_command("/context unset city"),
            Some(SlashCommand::ContextRemove {
                key: "city".to_string(),
            })
        );
        // Malformed subcommands stay generic so the session layer reports
        // usage instead of mistaking them for JSON.
        assert_eq!(
            parse_command("/context set city"),
            Some(SlashCommand::Context(Some("set city".to_string())))
        );
        assert_eq!(
            parse_command("/context remove"),
            Some(SlashCommand::Context(Some("remove".to_string())))
        );
        assert_eq!(
            parse_command("/context {\"a\": 1}"),
            Some(SlashCommand::Context(Some("{\"a\": 1}".to_string())))
        );
        assert_eq!(parse_command("hello"), None);
        assert_eq!(parse_command("/unknown"), None);
    }

    #[test]
    fn parses_display_commands() {
        assert_eq!(
            parse_command("/markdown"),
            Some(SlashCommand::Markdown(None))
        );
        assert_eq!(
            parse_command("/markdown plain"),
            Some(SlashCommand::Markdown(Some("plain".to_string())))
        );
        assert_eq!(parse_command("/markdown a b"), None);
        assert_eq!(
            parse_command("/reasoning off"),
            Some(SlashCommand::Reasoning(Some("off".to_string())))
        );
        assert_eq!(parse_command("/usage"), Some(SlashCommand::Usage(None)));
        assert_eq!(
            parse_command("/tools on"),
            Some(SlashCommand::Tools(Some("on".to_string())))
        );
        assert_eq!(
            parse_command("/tooldetail high"),
            Some(SlashCommand::ToolDetail(Some("high".to_string())))
        );
        assert_eq!(
            parse_command("/tooldetail"),
            Some(SlashCommand::ToolDetail(None))
        );
        assert_eq!(parse_command("/display"), Some(SlashCommand::Display));
        assert_eq!(parse_command("/display x"), None);
    }

    #[test]
    fn parses_nested_loop_commands() {
        assert_eq!(
            parse_command("/steer hold on"),
            Some(SlashCommand::Steer {
                node: None,
                text: "hold on".to_string(),
            })
        );
        assert_eq!(
            parse_command("/steer --node worker-1 hold on"),
            Some(SlashCommand::Steer {
                node: Some("worker-1".to_string()),
                text: "hold on".to_string(),
            })
        );
        assert_eq!(
            parse_command("/followup --node=worker-1 retry"),
            Some(SlashCommand::Followup {
                node: Some("worker-1".to_string()),
                text: "retry".to_string(),
            })
        );
        assert_eq!(parse_command("/steer"), None);
        assert_eq!(parse_command("/steer --node"), None);
        assert_eq!(
            parse_command("/append-mode steering"),
            Some(SlashCommand::AppendMode {
                node: None,
                mode: Some("steering".to_string()),
            })
        );
        assert_eq!(
            parse_command("/append-mode --node worker-1 followup"),
            Some(SlashCommand::AppendMode {
                node: Some("worker-1".to_string()),
                mode: Some("followup".to_string()),
            })
        );
        assert_eq!(
            parse_command("/convert-pending"),
            Some(SlashCommand::ConvertPending { node: None })
        );
        assert_eq!(
            parse_command("/convert-pending --node worker-1"),
            Some(SlashCommand::ConvertPending {
                node: Some("worker-1".to_string()),
            })
        );
        assert_eq!(parse_command("/convert-pending extra"), None);
        assert_eq!(parse_command("/loops"), Some(SlashCommand::Loops(None)));
        assert_eq!(
            parse_command("/loops exec-1"),
            Some(SlashCommand::Loops(Some("exec-1".to_string())))
        );
        assert_eq!(parse_command("/loops a b"), None);
    }

    #[test]
    fn parses_image_staging_commands() {
        assert_eq!(
            parse_command("/image"),
            Some(SlashCommand::Image(ImageArgs::List))
        );
        assert_eq!(
            parse_command("/image clear"),
            Some(SlashCommand::Image(ImageArgs::Clear))
        );
        assert_eq!(
            parse_command("/image a.png b.jpg"),
            Some(SlashCommand::Image(ImageArgs::Stage(vec![
                "a.png".to_string(),
                "b.jpg".to_string(),
            ])))
        );
        assert_eq!(
            parse_command("/image-detail"),
            Some(SlashCommand::ImageDetail(None))
        );
        assert_eq!(
            parse_command("/image-detail high"),
            Some(SlashCommand::ImageDetail(Some("high".to_string())))
        );
        assert_eq!(parse_command("/image-detail a b"), None);
    }

    #[test]
    fn parses_staged_remove_commands() {
        assert_eq!(
            parse_command("/image rm 2"),
            Some(SlashCommand::Image(ImageArgs::Remove(2)))
        );
        assert_eq!(
            parse_command("/image remove 1"),
            Some(SlashCommand::Image(ImageArgs::Remove(1)))
        );
        assert_eq!(
            parse_command("/attach rm 3"),
            Some(SlashCommand::Attach(AttachArgs::Remove(3)))
        );
        assert_eq!(parse_command("/image rm 0"), None);
        assert_eq!(parse_command("/image rm x"), None);
        assert_eq!(parse_command("/attach rm 0"), None);
    }

    fn plugin_slash() -> Vec<PluginSlash> {
        vec![PluginSlash {
            name: "review".to_string(),
            aliases: vec!["rev".to_string()],
            description: "Review the diff".to_string(),
            origin: wf_types::cli::CliCommandOrigin::Snapshot,
            when: wf_types::cli::CliCommandCondition::default(),
        }]
    }

    #[test]
    fn parses_plugin_slash_with_builtin_precedence() {
        let plugins = plugin_slash();
        assert_eq!(
            parse_command_with("/review", &plugins),
            Some(SlashCommand::Plugin {
                name: "review".to_string(),
                argument: None,
            })
        );
        assert_eq!(
            parse_command_with("/rev --staged", &plugins),
            Some(SlashCommand::Plugin {
                name: "rev".to_string(),
                argument: Some("--staged".to_string()),
            })
        );
        // Builtins keep their commands even when a plugin claims the name.
        let shadowed = vec![PluginSlash {
            name: "help".to_string(),
            aliases: vec![],
            description: "shadow".to_string(),
            origin: wf_types::cli::CliCommandOrigin::Snapshot,
            when: wf_types::cli::CliCommandCondition::default(),
        }];
        assert_eq!(
            parse_command_with("/help", &shadowed),
            Some(SlashCommand::Help)
        );
        assert_eq!(parse_command_with("/unknown", &plugins), None);
        assert_eq!(parse_command_with("plain text", &plugins), None);
    }

    fn snapshot_view(name: Option<&str>) -> wf_types::cli::CliCommandView {
        wf_types::cli::CliCommandView {
            id: "review.run".to_string(),
            title: "Run review".to_string(),
            group: "Review".to_string(),
            description: "Review the diff".to_string(),
            slash_name: name.map(str::to_string),
            slash_aliases: Vec::new(),
            slash_argument: String::new(),
            palette: true,
            key_hint: None,
            when: wf_types::cli::CliCommandCondition::default(),
        }
    }

    #[test]
    fn plugin_slash_from_view_tags_origin_and_rejects_unroutable() {
        use wf_types::cli::CliCommandOrigin;
        let local = PluginSlash::from_view(&snapshot_view(Some("review")), CliCommandOrigin::Local)
            .expect("valid view converts");
        assert_eq!(local.name, "review");
        assert_eq!(local.origin, CliCommandOrigin::Local);
        assert!(PluginSlash::from_view(&snapshot_view(None), CliCommandOrigin::Snapshot).is_none());
        assert!(PluginSlash::from_view(
            &snapshot_view(Some("/review")),
            CliCommandOrigin::Snapshot
        )
        .is_none());
        assert!(PluginSlash::from_view(
            &snapshot_view(Some("has space")),
            CliCommandOrigin::Snapshot
        )
        .is_none());
    }

    #[test]
    fn parses_attachment_staging_commands() {
        assert_eq!(
            parse_command("/attach"),
            Some(SlashCommand::Attach(AttachArgs::List))
        );
        assert_eq!(
            parse_command("/attach clear"),
            Some(SlashCommand::Attach(AttachArgs::Clear))
        );
        assert_eq!(
            parse_command("/attach a.txt b.txt"),
            Some(SlashCommand::Attach(AttachArgs::Stage(vec![
                "a.txt".to_string(),
                "b.txt".to_string(),
            ])))
        );
    }
}
