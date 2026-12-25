//! The command registry: the single definition of every user-facing command.
//!
//! A command carries its stable id, display metadata, default key scopes,
//! leader chord, slash name and whether it appears in the command palette.
//! The keymap, the command palette, the slash parser and the help view all
//! derive from this table, so a new command is added in exactly one place.
//!
//! Execution is addressed by id: commands that map onto a low-level
//! [`KeyAction`] carry one, while session commands are dispatched by the
//! caller from the id alone.
//!
//! Plugin commands live beside the builtin table in [`CommandRegistry`]:
//! owned definitions converted from engine snapshots through JSON, merged
//! into slash lookup, palette rows and suggestions. Builtins win an exact
//! slash-name collision; the conflicting plugin row stays listed with its
//! own id so the shadowing stays visible instead of silent.

use std::collections::HashMap;

use crate::keymap::{CKey, Key, KeyAction, KeymapContext};

/// Re-exported so shells name command origins without depending on
/// `wf-types` directly for this vocabulary.
pub use wf_types::cli::CliCommandOrigin;

/// The key that starts a leader sequence.
///
/// `Ctrl-X` is already the transcript decision-anchor shortcut, so the
/// leader uses the free `Ctrl-W`.
pub const LEADER: Key = Key::ctrl(CKey::Char('w'));

/// Leader sequence timeout in milliseconds.
pub const LEADER_TIMEOUT_MS: u64 = 2_000;

/// One key scope: the context a group of keys is active in.
#[derive(Debug, Clone, Copy)]
pub struct BindingScope {
    pub context: KeymapContext,
    pub keys: &'static [Key],
}

const fn scope(context: KeymapContext, keys: &'static [Key]) -> BindingScope {
    BindingScope { context, keys }
}

/// Slash exposure of a command.
#[derive(Debug, Clone, Copy)]
pub struct SlashSpec {
    /// Primary name without the leading slash.
    pub name: &'static str,
    /// Alternative names, all without the leading slash.
    pub aliases: &'static [&'static str],
    /// Argument syntax shown in help (`""` when the command takes none).
    pub argument: &'static str,
}

/// One command definition.
#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub description: &'static str,
    /// Low-level action for commands the UI can execute directly.
    pub action: Option<KeyAction>,
    pub scopes: &'static [BindingScope],
    /// Keys pressed after the leader, empty when the command has no chord.
    pub leader: &'static [Key],
    pub slash: Option<SlashSpec>,
    pub palette: bool,
}

impl CommandSpec {
    /// First default chord, used for shortcut hints.
    pub fn shortcut(&self) -> Option<String> {
        if let Some(scope) = self.scopes.iter().find(|scope| !scope.keys.is_empty()) {
            return scope.keys.first().map(Key::describe);
        }
        self.leader
            .first()
            .map(|key| format!("{} {}", LEADER.describe(), key.describe()))
    }
}

const fn key(code: CKey) -> Key {
    Key::plain(code)
}

const fn ctrl(c: char) -> Key {
    Key::ctrl(CKey::Char(c))
}

const fn ctrl_shift(c: char) -> Key {
    Key {
        code: CKey::Char(c),
        ctrl: true,
        alt: false,
        shift: true,
    }
}

const fn alt(code: CKey) -> Key {
    Key {
        code,
        ctrl: false,
        alt: true,
        shift: false,
    }
}

const fn alt_char(c: char) -> Key {
    alt(CKey::Char(c))
}

/// Every command. Order defines palette group and row order.
pub static COMMANDS: &[CommandSpec] = &[
    // Application.
    CommandSpec {
        id: "app.quit",
        title: "Quit",
        group: "App",
        description: "Exit the TUI",
        action: Some(KeyAction::Quit),
        scopes: &[scope(KeymapContext::Global, &[ctrl('q')])],
        leader: &[key(CKey::Char('q'))],
        slash: Some(SlashSpec {
            name: "quit",
            aliases: &["q", "exit"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "app.help",
        title: "Help",
        group: "App",
        description: "Show keys and commands",
        action: Some(KeyAction::Help),
        scopes: &[scope(KeymapContext::Global, &[key(CKey::Char('?'))])],
        leader: &[key(CKey::Char('h'))],
        slash: Some(SlashSpec {
            name: "help",
            aliases: &["?"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "app.redraw",
        title: "Redraw",
        group: "App",
        description: "Repaint the screen",
        action: Some(KeyAction::Redraw),
        scopes: &[scope(KeymapContext::Global, &[ctrl('l')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "app.interrupt",
        title: "Interrupt",
        group: "App",
        description: "Interrupt the running turn",
        action: Some(KeyAction::Interrupt),
        scopes: &[scope(KeymapContext::Global, &[ctrl('c')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "command.palette",
        title: "Command palette",
        group: "App",
        description: "Search and run a command",
        action: Some(KeyAction::Palette),
        scopes: &[scope(KeymapContext::Global, &[ctrl('p')])],
        leader: &[key(CKey::Char('p'))],
        slash: None,
        palette: false,
    },
    // Session.
    CommandSpec {
        id: "session.new",
        title: "New session",
        group: "Session",
        description: "Start a new session tab",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('n'))],
        slash: Some(SlashSpec {
            name: "new",
            aliases: &["n"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.list",
        title: "Sessions",
        group: "Session",
        description: "Browse and switch sessions",
        action: Some(KeyAction::SessionList),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('s'), alt_char('S')],
        )],
        leader: &[key(CKey::Char('l'))],
        slash: Some(SlashSpec {
            name: "sessions",
            aliases: &["list", "session"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.model",
        title: "Model",
        group: "Session",
        description: "Pick the model profile for the next turns",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('m'))],
        slash: Some(SlashSpec {
            name: "model",
            aliases: &["m"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.thinking",
        title: "Thinking",
        group: "Session",
        description: "Cycle or set the thinking level for the next turns (bare cycles, show lists, clear resets)",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "thinking",
            aliases: &["effort"],
            argument: "level",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.skills",
        title: "Skills",
        group: "Session",
        description: "List and run a skill",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('s'))],
        slash: Some(SlashSpec {
            name: "skills",
            aliases: &["skill"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.workflows",
        title: "Workflows",
        group: "Session",
        description: "List and run a workflow",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('w'))],
        slash: Some(SlashSpec {
            name: "workflows",
            aliases: &["workflow"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.queued",
        title: "Queued prompts",
        group: "Session",
        description: "Manage queued prompts",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('u'))],
        slash: Some(SlashSpec {
            name: "queued",
            aliases: &["queue"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.editor",
        title: "Editor",
        group: "Session",
        description: "Edit the draft in $EDITOR",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('e'))],
        slash: Some(SlashSpec {
            name: "editor",
            aliases: &["edit"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.auth",
        title: "Auth",
        group: "Session",
        description: "Log in or out of LLM providers",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('a'))],
        slash: Some(SlashSpec {
            name: "auth",
            aliases: &["login"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.copy",
        title: "Copy",
        group: "Session",
        description: "Copy a message (per turn), code block, tool output, prompt or reasoning; all = every code block in the transcript",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('y'))],
        slash: Some(SlashSpec {
            name: "copy",
            aliases: &["y"],
            argument: "message | code | tool | user | reasoning | all | id [N]",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.web",
        title: "Web link",
        group: "Session",
        description: "Copy the web conversation link for this session",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('o'))],
        slash: Some(SlashSpec {
            name: "web",
            aliases: &["open-web"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.resume",
        title: "Resume",
        group: "Session",
        description: "Resume a recent session",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('r'))],
        slash: Some(SlashSpec {
            name: "resume",
            aliases: &["recent"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.recap",
        title: "Recap",
        group: "Session",
        description: "Show a one-line recap of where the turn left off",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "recap",
            aliases: &[],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.compact",
        title: "Compact context",
        group: "Session",
        description: "Compact the current agent loop through its bound engine",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "compact",
            aliases: &[],
            argument: "[reason]",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.tree",
        title: "Session tree",
        group: "Session",
        description: "Browse this session as a navigable tree (also on double-Esc)",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('b'))],
        slash: Some(SlashSpec {
            name: "tree",
            aliases: &[],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.fork",
        title: "Branch to new tab",
        group: "Session",
        description: "Branch this session into a new tab (history is preserved)",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('f'))],
        slash: Some(SlashSpec {
            name: "fork",
            aliases: &["branch"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.image",
        title: "Images",
        group: "Session",
        description: "Stage images for the next turn (/image <path-or-url>...)",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "image",
            aliases: &["images"],
            argument: "<path-or-url>... | clear",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.image_detail",
        title: "Image Detail",
        group: "Session",
        description:
            "Detail for newly staged images (/image-detail [auto|low|high|original|clear])",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "image-detail",
            aliases: &["image_detail"],
            argument: "[auto|low|high|original|clear]",
        }),
        palette: true,
    },
    CommandSpec {
        id: "agent.append_mode_steering",
        title: "Append Mode: Steering",
        group: "Agent",
        description: "Set runtime append mode to steering",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "append-mode-steering",
            aliases: &[],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "agent.append_mode_followup",
        title: "Append Mode: Follow-up",
        group: "Agent",
        description: "Set runtime append mode to follow-up",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "append-mode-followup",
            aliases: &[],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "agent.convert_pending",
        title: "Convert Pending to Steering",
        group: "Agent",
        description: "Move buffered follow-ups into steering",
        action: None,
        scopes: &[],
        leader: &[],
        slash: Some(SlashSpec {
            name: "convert-pending",
            aliases: &["steer-pending"],
            argument: "",
        }),
        palette: true,
    },
    CommandSpec {
        id: "session.executions",
        title: "Executions",
        group: "Session",
        description: "List recent executions",
        action: None,
        scopes: &[],
        leader: &[key(CKey::Char('x'))],
        slash: Some(SlashSpec {
            name: "executions",
            aliases: &["exec"],
            argument: "",
        }),
        palette: true,
    },
    // Tabs.
    CommandSpec {
        id: "tab.new",
        title: "New tab",
        group: "Tabs",
        description: "Open a new session tab",
        action: Some(KeyAction::TabNew),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('t'), alt_char('T')],
        )],
        leader: &[key(CKey::Char('t'))],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.close",
        title: "Close tab",
        group: "Tabs",
        description: "Close the active session tab",
        action: Some(KeyAction::TabClose),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('w'), alt_char('W')],
        )],
        leader: &[key(CKey::Char('c'))],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.next",
        title: "Next tab",
        group: "Tabs",
        description: "Focus the next session tab",
        action: Some(KeyAction::TabNext),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char(']'), alt(CKey::Right)],
        )],
        leader: &[key(CKey::Char('.'))],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.prev",
        title: "Previous tab",
        group: "Tabs",
        description: "Focus the previous session tab",
        action: Some(KeyAction::TabPrev),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('['), alt(CKey::Left)],
        )],
        leader: &[key(CKey::Char(','))],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.1",
        title: "Pick tab 1",
        group: "Tabs",
        description: "Focus session tab 1",
        action: Some(KeyAction::TabPick(1)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('1')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.2",
        title: "Pick tab 2",
        group: "Tabs",
        description: "Focus session tab 2",
        action: Some(KeyAction::TabPick(2)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('2')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.3",
        title: "Pick tab 3",
        group: "Tabs",
        description: "Focus session tab 3",
        action: Some(KeyAction::TabPick(3)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('3')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.4",
        title: "Pick tab 4",
        group: "Tabs",
        description: "Focus session tab 4",
        action: Some(KeyAction::TabPick(4)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('4')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.5",
        title: "Pick tab 5",
        group: "Tabs",
        description: "Focus session tab 5",
        action: Some(KeyAction::TabPick(5)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('5')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.6",
        title: "Pick tab 6",
        group: "Tabs",
        description: "Focus session tab 6",
        action: Some(KeyAction::TabPick(6)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('6')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.7",
        title: "Pick tab 7",
        group: "Tabs",
        description: "Focus session tab 7",
        action: Some(KeyAction::TabPick(7)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('7')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.8",
        title: "Pick tab 8",
        group: "Tabs",
        description: "Focus session tab 8",
        action: Some(KeyAction::TabPick(8)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('8')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pick.9",
        title: "Pick tab 9",
        group: "Tabs",
        description: "Focus session tab 9",
        action: Some(KeyAction::TabPick(9)),
        scopes: &[scope(KeymapContext::Global, &[alt_char('9')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.pin",
        title: "Pin tab",
        group: "Tabs",
        description: "Toggle pin on the active tab",
        action: Some(KeyAction::TabPin),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('p'), alt_char('P')],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.move_prev",
        title: "Move tab left",
        group: "Tabs",
        description: "Move the active tab one slot toward the start",
        action: Some(KeyAction::TabMovePrev),
        scopes: &[scope(KeymapContext::Global, &[alt_char(',')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.move_next",
        title: "Move tab right",
        group: "Tabs",
        description: "Move the active tab one slot toward the end",
        action: Some(KeyAction::TabMoveNext),
        scopes: &[scope(KeymapContext::Global, &[alt_char('.')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.parent",
        title: "Parent tab",
        group: "Tabs",
        description: "Focus the parent of the active sub-agent tab",
        action: Some(KeyAction::TabParent),
        scopes: &[scope(KeymapContext::Global, &[alt(CKey::Up)])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.child",
        title: "Child tab",
        group: "Tabs",
        description: "Focus the first child of the active tab",
        action: Some(KeyAction::TabChild),
        scopes: &[scope(KeymapContext::Global, &[alt(CKey::Down)])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.child_next",
        title: "Next child tab",
        group: "Tabs",
        description: "Cycle to the next child tab",
        action: Some(KeyAction::TabChildNext),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('j'), alt_char('J')],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "tab.child_prev",
        title: "Previous child tab",
        group: "Tabs",
        description: "Cycle to the previous child tab",
        action: Some(KeyAction::TabChildPrev),
        scopes: &[scope(
            KeymapContext::Global,
            &[alt_char('k'), alt_char('K')],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    // Shared navigation.
    CommandSpec {
        id: "ui.move_prev",
        title: "Move up",
        group: "Navigation",
        description: "Move the selection up",
        action: Some(KeyAction::MovePrev),
        scopes: &[
            scope(KeymapContext::List, &[key(CKey::Up), key(CKey::Char('k'))]),
            scope(KeymapContext::Panel, &[key(CKey::Up), key(CKey::Char('k'))]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.move_next",
        title: "Move down",
        group: "Navigation",
        description: "Move the selection down",
        action: Some(KeyAction::MoveNext),
        scopes: &[
            scope(
                KeymapContext::List,
                &[key(CKey::Down), key(CKey::Char('j'))],
            ),
            scope(
                KeymapContext::Panel,
                &[key(CKey::Down), key(CKey::Char('j'))],
            ),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.select",
        title: "Select",
        group: "Navigation",
        description: "Accept the selected item",
        action: Some(KeyAction::Select),
        scopes: &[
            scope(KeymapContext::List, &[key(CKey::Enter)]),
            scope(KeymapContext::Panel, &[key(CKey::Enter)]),
            scope(KeymapContext::Question, &[key(CKey::Enter)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.back",
        title: "Back",
        group: "Navigation",
        description: "Leave the current view",
        action: Some(KeyAction::Back),
        scopes: &[
            scope(KeymapContext::List, &[key(CKey::Esc), key(CKey::Char('q'))]),
            scope(
                KeymapContext::Detail,
                &[key(CKey::Esc), key(CKey::Char('q'))],
            ),
            scope(KeymapContext::Chat, &[key(CKey::Esc)]),
            scope(KeymapContext::Composer, &[key(CKey::Esc)]),
            scope(KeymapContext::Panel, &[key(CKey::Esc)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.cancel",
        title: "Cancel",
        group: "Navigation",
        description: "Dismiss the active modal",
        action: Some(KeyAction::Cancel),
        scopes: &[
            scope(KeymapContext::Modal, &[key(CKey::Esc)]),
            scope(KeymapContext::Approval, &[key(CKey::Esc)]),
            scope(KeymapContext::Question, &[key(CKey::Esc)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.submit",
        title: "Submit",
        group: "Navigation",
        description: "Submit the current input",
        action: Some(KeyAction::Submit),
        scopes: &[
            scope(KeymapContext::Chat, &[key(CKey::Enter)]),
            scope(KeymapContext::Input, &[key(CKey::Enter)]),
            scope(KeymapContext::Composer, &[key(CKey::Enter)]),
            scope(KeymapContext::Modal, &[key(CKey::Enter)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.refresh",
        title: "Refresh",
        group: "Navigation",
        description: "Reload the current list",
        action: Some(KeyAction::Refresh),
        scopes: &[scope(
            KeymapContext::List,
            &[key(CKey::Char('R')), key(CKey::Char('r'))],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.delete",
        title: "Delete",
        group: "Navigation",
        description: "Delete the selected item",
        action: Some(KeyAction::Delete),
        scopes: &[
            scope(KeymapContext::List, &[key(CKey::Char('D'))]),
            scope(KeymapContext::Detail, &[key(CKey::Char('D'))]),
            scope(
                KeymapContext::Panel,
                &[key(CKey::Char('D')), key(CKey::Delete)],
            ),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.new",
        title: "New",
        group: "Navigation",
        description: "Create a new item",
        action: Some(KeyAction::New),
        scopes: &[scope(KeymapContext::List, &[key(CKey::Char('N'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.edit",
        title: "Edit",
        group: "Navigation",
        description: "Edit the selected item",
        action: Some(KeyAction::Edit),
        scopes: &[
            scope(KeymapContext::Detail, &[key(CKey::Char('E'))]),
            scope(KeymapContext::Panel, &[key(CKey::Char('E'))]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.history_prev",
        title: "Previous history",
        group: "Navigation",
        description: "Recall the previous input",
        action: Some(KeyAction::HistoryPrev),
        scopes: &[
            scope(KeymapContext::Chat, &[key(CKey::Up)]),
            scope(KeymapContext::Input, &[key(CKey::Up)]),
            scope(KeymapContext::Composer, &[key(CKey::Up)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.history_next",
        title: "Next history",
        group: "Navigation",
        description: "Recall the next input",
        action: Some(KeyAction::HistoryNext),
        scopes: &[
            scope(KeymapContext::Chat, &[key(CKey::Down)]),
            scope(KeymapContext::Input, &[key(CKey::Down)]),
            scope(KeymapContext::Composer, &[key(CKey::Down)]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.clear",
        title: "Clear input",
        group: "Navigation",
        description: "Clear the current input or filter",
        action: Some(KeyAction::Clear),
        scopes: &[
            scope(KeymapContext::Input, &[key(CKey::Esc)]),
            scope(KeymapContext::Composer, &[ctrl('u')]),
            scope(KeymapContext::Panel, &[ctrl('u')]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.clear_all",
        title: "Clear all input",
        group: "Navigation",
        description: "Archive the draft and clear the whole input",
        action: Some(KeyAction::ClearAll),
        scopes: &[scope(KeymapContext::Composer, &[ctrl_shift('U')])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.scan",
        title: "Scan",
        group: "Navigation",
        description: "Scan for new items",
        action: Some(KeyAction::Scan),
        scopes: &[scope(KeymapContext::Panel, &[key(CKey::Char('S'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.reload",
        title: "Reload",
        group: "Navigation",
        description: "Clear caches and reload",
        action: Some(KeyAction::Reload),
        scopes: &[scope(KeymapContext::Panel, &[key(CKey::Char('R'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.cache_clear",
        title: "Clear cache",
        group: "Navigation",
        description: "Drop cached content",
        action: Some(KeyAction::CacheClear),
        scopes: &[scope(KeymapContext::Panel, &[key(CKey::Char('C'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "ui.cycle_mode",
        title: "Cycle mode",
        group: "Navigation",
        description: "Cycle the active panel mode",
        action: Some(KeyAction::CycleMode),
        scopes: &[scope(KeymapContext::Panel, &[key(CKey::Tab)])],
        leader: &[],
        slash: None,
        palette: false,
    },
    // Approval.
    CommandSpec {
        id: "approval.approve",
        title: "Approve",
        group: "Approval",
        description: "Allow this call once",
        action: Some(KeyAction::Approve),
        scopes: &[
            scope(KeymapContext::Modal, &[key(CKey::Char('y'))]),
            scope(KeymapContext::Approval, &[key(CKey::Char('y'))]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "approval.approve_all",
        title: "Approve all",
        group: "Approval",
        description: "Allow this tool for the session",
        action: Some(KeyAction::ApproveAll),
        scopes: &[
            scope(KeymapContext::Modal, &[key(CKey::Char('a'))]),
            scope(KeymapContext::Approval, &[key(CKey::Char('a'))]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "approval.deny",
        title: "Deny all",
        group: "Approval",
        description: "Deny this tool for the session",
        action: Some(KeyAction::Deny),
        scopes: &[
            scope(KeymapContext::Modal, &[key(CKey::Char('n'))]),
            scope(KeymapContext::Approval, &[key(CKey::Char('n'))]),
        ],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "approval.deny_once",
        title: "Deny once",
        group: "Approval",
        description: "Deny this call only",
        action: Some(KeyAction::DenyOnce),
        scopes: &[scope(KeymapContext::Approval, &[key(CKey::Char('d'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "approval.cancel",
        title: "Cancel approval",
        group: "Approval",
        description: "Dismiss the approval request",
        action: Some(KeyAction::Cancel),
        scopes: &[scope(KeymapContext::Approval, &[key(CKey::Char('c'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    // Question picks.
    CommandSpec {
        id: "question.pick.1",
        title: "Pick option 1",
        group: "Question",
        description: "Choose the first option",
        action: Some(KeyAction::Pick(1)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('1'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.2",
        title: "Pick option 2",
        group: "Question",
        description: "Choose the second option",
        action: Some(KeyAction::Pick(2)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('2'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.3",
        title: "Pick option 3",
        group: "Question",
        description: "Choose the third option",
        action: Some(KeyAction::Pick(3)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('3'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.4",
        title: "Pick option 4",
        group: "Question",
        description: "Choose the fourth option",
        action: Some(KeyAction::Pick(4)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('4'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.5",
        title: "Pick option 5",
        group: "Question",
        description: "Choose the fifth option",
        action: Some(KeyAction::Pick(5)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('5'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.6",
        title: "Pick option 6",
        group: "Question",
        description: "Choose the sixth option",
        action: Some(KeyAction::Pick(6)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('6'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.7",
        title: "Pick option 7",
        group: "Question",
        description: "Choose the seventh option",
        action: Some(KeyAction::Pick(7)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('7'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.8",
        title: "Pick option 8",
        group: "Question",
        description: "Choose the eighth option",
        action: Some(KeyAction::Pick(8)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('8'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "question.pick.9",
        title: "Pick option 9",
        group: "Question",
        description: "Choose the ninth option",
        action: Some(KeyAction::Pick(9)),
        scopes: &[scope(KeymapContext::Question, &[key(CKey::Char('9'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
    // Prompt-update confirmation.
    CommandSpec {
        id: "prompt_update.apply",
        title: "Apply prompt",
        group: "Prompt Update",
        description: "Apply the candidate system prompt for this task",
        action: Some(KeyAction::Apply),
        scopes: &[scope(
            KeymapContext::PromptUpdate,
            &[key(CKey::Char('y')), key(CKey::Enter)],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "prompt_update.defer",
        title: "Defer prompt",
        group: "Prompt Update",
        description: "Keep the active system prompt for this task",
        action: Some(KeyAction::Defer),
        scopes: &[scope(
            KeymapContext::PromptUpdate,
            &[key(CKey::Char('n')), key(CKey::Esc)],
        )],
        leader: &[],
        slash: None,
        palette: false,
    },
    CommandSpec {
        id: "prompt_update.toggle_diff",
        title: "Toggle diff",
        group: "Prompt Update",
        description: "Open the full-screen diff of the prompt change",
        action: Some(KeyAction::ToggleDiff),
        scopes: &[scope(KeymapContext::PromptUpdate, &[key(CKey::Char('d'))])],
        leader: &[],
        slash: None,
        palette: false,
    },
];

/// Look a command up by its stable id.
pub fn by_id(id: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| spec.id == id)
}

/// The builtin command active for `key` in `context`, if any.
pub fn scoped_command(context: KeymapContext, key: Key) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| {
        spec.scopes
            .iter()
            .any(|scope| scope.context == context && scope.keys.contains(&key))
    })
}

/// Commands shown in the palette, in registry order.
pub fn palette_commands() -> impl Iterator<Item = &'static CommandSpec> {
    COMMANDS.iter().filter(|spec| spec.palette)
}

/// Resolve a typed slash command (leading slash optional).
pub fn lookup_slash(typed: &str) -> Option<&'static CommandSpec> {
    let needle = typed.trim().trim_start_matches('/');
    if needle.is_empty() {
        return None;
    }
    COMMANDS.iter().find(|spec| {
        spec.slash.is_some_and(|slash| {
            slash.name.eq_ignore_ascii_case(needle)
                || slash
                    .aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(needle))
        })
    })
}

/// Closest slash command names for an unknown command.
pub fn slash_suggestions(typed: &str, limit: usize) -> Vec<String> {
    slash_suggestions_with(typed, limit, &CommandRegistry::new())
}

/// Owned plugin command: the same JSON shape the engine publishes, so a
/// shell converts snapshots through `serde_json::Value` without depending
/// on the plugin crates. Builtins stay `&'static`; plugins stay owned.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct RuntimeCommand {
    /// Stable command id (`<plugin>.<verb>`); doubles as the registry key.
    pub id: String,
    /// Short display title for palette rows and help.
    pub title: String,
    /// Palette group and help section.
    pub group: String,
    /// One-line description for palette filtering and help.
    pub description: String,
    /// Slash name without the leading slash, if the command has one.
    #[serde(default)]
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
    /// Display-only default key hint; the host keymap always wins.
    #[serde(default)]
    pub key_hint: Option<String>,
    /// Real key binding the host installs by command id. Absent means the
    /// plugin declares no key. Distinct from the display-only `key_hint`.
    #[serde(default)]
    pub key_binding: Option<wf_types::cli::CliKeyBinding>,
    /// Where this command was declared: machine-local plugins shadow
    /// snapshot entries sharing one id. Absent on older wire payloads,
    /// which always arrived over the snapshot channel.
    #[serde(default)]
    pub origin: wf_types::cli::CliCommandOrigin,
    /// Applicability condition carried from the snapshot. Screens and
    /// roles stay unevaluated until per-screen and identity context
    /// lands in the shells; connection and overlay filter at dispatch.
    #[serde(default)]
    pub when: wf_types::cli::CliCommandCondition,
}

fn default_palette() -> bool {
    true
}

impl RuntimeCommand {
    /// Convert one snapshot view into a registry command, re-validating
    /// the entry the same way the engine does: empty ids, whitespace,
    /// leading slashes and palette rows without a slash name are
    /// rejected so the shell never lists an unroutable command. Invalid
    /// entries fail per-entry; the caller keeps the rest of the snapshot.
    pub fn from_view(
        view: &wf_types::cli::CliCommandView,
        origin: wf_types::cli::CliCommandOrigin,
    ) -> Option<Self> {
        if view.id.trim().is_empty() || view.id.chars().any(char::is_whitespace) {
            return None;
        }
        if view.id.starts_with('/') || view.title.trim().is_empty() {
            return None;
        }
        let bare = |name: &str| {
            !name.trim().is_empty()
                && !name.starts_with('/')
                && !name.chars().any(char::is_whitespace)
        };
        match view.slash_name.as_deref() {
            None if view.palette => return None,
            Some(name) if !bare(name) => return None,
            _ => {}
        }
        if view.slash_aliases.iter().any(|alias| !bare(alias)) {
            return None;
        }
        Some(Self {
            id: view.id.clone(),
            title: view.title.clone(),
            group: view.group.clone(),
            description: view.description.clone(),
            slash_name: view.slash_name.clone(),
            slash_aliases: view.slash_aliases.clone(),
            slash_argument: view.slash_argument.clone(),
            palette: view.palette,
            key_hint: view.key_hint.clone(),
            key_binding: view.key_binding.clone(),
            origin,
            when: view.when.clone(),
        })
    }

    /// Every slash spelling of this command: the primary name first.
    pub fn slash_names(&self) -> Vec<&str> {
        let mut names = Vec::new();
        if let Some(name) = self.slash_name.as_deref() {
            names.push(name);
        }
        names.extend(self.slash_aliases.iter().map(String::as_str));
        names
    }

    /// Palette label: `/<name> <argument>` mirroring the builtin rows.
    pub fn palette_label(&self) -> String {
        let mut label = match self.slash_name.as_deref() {
            Some(name) => format!("/{name}"),
            None => format!("/{}", self.id),
        };
        if !self.slash_argument.is_empty() {
            label.push(' ');
            label.push_str(&self.slash_argument);
        }
        label
    }

    /// Connection and overlay part of the applicability condition.
    /// Screen and role scoping stays with the host until per-screen and
    /// identity context lands in the shells; only the two shell-local
    /// signals filter here.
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

/// Runtime registry for plugin commands. Registration order decides
/// palette and suggestion order; a duplicate id is refused so two plugins
/// never silently share one command.
#[derive(Debug, Default)]
pub struct CommandRegistry {
    commands: HashMap<String, RuntimeCommand>,
    order: Vec<String>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one plugin command. Empty ids and duplicate ids fail so
    /// activation surfaces the conflict instead of dropping a command.
    pub fn register(&mut self, command: RuntimeCommand) -> Result<(), String> {
        if command.id.trim().is_empty() {
            return Err("plugin command id must not be empty".to_string());
        }
        if self.commands.contains_key(&command.id) {
            return Err(format!(
                "plugin command '{}' is already registered",
                command.id
            ));
        }
        self.order.push(command.id.clone());
        self.commands.insert(command.id.clone(), command);
        Ok(())
    }

    /// Remove one plugin command; `false` means the id was not present.
    pub fn unregister(&mut self, id: &str) -> bool {
        if self.commands.remove(id).is_none() {
            return false;
        }
        self.order.retain(|item| item != id);
        true
    }

    /// Drop every plugin command without touching the builtin table.
    pub fn clear(&mut self) {
        self.commands.clear();
        self.order.clear();
    }

    pub fn get(&self, id: &str) -> Option<&RuntimeCommand> {
        self.commands.get(id)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Plugin commands in registration order.
    pub fn ordered(&self) -> impl Iterator<Item = &RuntimeCommand> {
        self.order.iter().filter_map(|id| self.commands.get(id))
    }

    /// Look a plugin command up by its typed slash name or alias
    /// (leading slash optional, ASCII case-insensitive).
    pub fn lookup_slash(&self, typed: &str) -> Option<&RuntimeCommand> {
        let needle = typed.trim().trim_start_matches('/');
        if needle.is_empty() {
            return None;
        }
        self.ordered().find(|command| {
            command
                .slash_names()
                .iter()
                .any(|name| name.eq_ignore_ascii_case(needle))
        })
    }

    /// Plugin commands shown in the palette, in registration order.
    pub fn palette(&self) -> impl Iterator<Item = &RuntimeCommand> {
        self.ordered().filter(|command| command.palette)
    }
}

/// What a typed slash word resolved to: builtins win an exact collision
/// so the shell keeps its own commands; the shadowed plugin row stays
/// listed under its own id.
#[derive(Debug, Clone, Copy)]
pub enum SlashHit<'a> {
    Builtin(&'static CommandSpec),
    Plugin(&'a RuntimeCommand),
}

impl SlashHit<'_> {
    pub fn id(&self) -> &str {
        match self {
            Self::Builtin(spec) => spec.id,
            Self::Plugin(command) => command.id.as_str(),
        }
    }
}

/// Resolve a typed slash command against builtins first, then plugins.
/// Returns `None` for an empty word, exactly like [`lookup_slash`].
pub fn lookup_slash_with<'a>(typed: &str, plugins: &'a CommandRegistry) -> Option<SlashHit<'a>> {
    if let Some(spec) = lookup_slash(typed) {
        return Some(SlashHit::Builtin(spec));
    }
    plugins.lookup_slash(typed).map(SlashHit::Plugin)
}

/// Closest slash names for an unknown command, builtins first in builtin
/// order, then plugin names in registration order, capped at `limit`.
pub fn slash_suggestions_with(typed: &str, limit: usize, plugins: &CommandRegistry) -> Vec<String> {
    let mut out = slash_suggestions_inner(typed, limit);
    if out.len() >= limit {
        return out;
    }
    let needle = typed.trim().trim_start_matches('/').to_lowercase();
    if needle.is_empty() {
        return out;
    }
    let mut plugin_names: Vec<&str> = Vec::new();
    for command in plugins.ordered() {
        for name in command.slash_names() {
            let lower = name.to_lowercase();
            if (lower.starts_with(&needle) || edit_distance(&needle, &lower) <= 2)
                && !plugin_names.contains(&name)
            {
                plugin_names.push(name);
            }
        }
    }
    plugin_names.sort_unstable();
    for name in plugin_names {
        let formatted = format!("/{name}");
        if !out.contains(&formatted) {
            out.push(formatted);
        }
        if out.len() == limit {
            break;
        }
    }
    out
}

/// One plugin completion suggestion for the composer ghost line: the first
/// source in merge order whose trigger prefix matches `buffer` wins, and
/// ambiguous items resolve to their longest common prefix. Every result is a
/// strict prefix extension of `buffer`, and whitespace in the buffer disables
/// completion so paths with spaces never half-complete.
pub fn plugin_completion_suggestion(
    buffer: &str,
    sources: &[wf_types::cli::CliCompletionSource],
) -> Option<String> {
    for source in sources {
        let active = source
            .trigger_chars
            .iter()
            .any(|trigger| !trigger.is_empty() && buffer.starts_with(trigger.as_str()));
        if !active {
            continue;
        }
        if buffer.chars().any(char::is_whitespace) {
            continue;
        }
        let mut candidates: Vec<&str> = source
            .items
            .iter()
            .map(|item| item.value.as_str())
            .filter(|value| !value.is_empty() && value.starts_with(buffer))
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        match candidates.as_slice() {
            [only] if only.len() > buffer.len() => return Some((*only).to_string()),
            _ => {
                let prefix = longest_completion_prefix(&candidates)?;
                if prefix.len() > buffer.len() {
                    return Some(prefix);
                }
            }
        }
    }
    None
}

fn longest_completion_prefix(candidates: &[&str]) -> Option<String> {
    let mut prefix: Option<String> = None;
    for candidate in candidates {
        match &prefix {
            None => prefix = Some((*candidate).to_string()),
            Some(current) => {
                let common = current
                    .char_indices()
                    .zip(candidate.chars())
                    .take_while(|((_, a), b)| a == b)
                    .count();
                let kept: String = current.chars().take(common).collect();
                if kept.is_empty() {
                    return None;
                }
                prefix = Some(kept);
            }
        }
    }
    prefix
}

/// One CLI input-chain step for the host runner: pass the text through,
/// rewrite it for the next handler, or take over with a direct echo that
/// skips the default dispatch path. Mirrors the
/// `wf-plugin-sdk::parse_cli_input_outcome` mapping without adding a
/// dependency edge; both sides share the pass/rewrite/takeover contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliInputStep {
    Pass,
    Rewrite(String),
    Takeover(String),
}

/// Rewrite one CLI buffer through an ordered handler chain: each step may
/// pass, rewrite the text or take over with a direct echo. A takeover
/// stops the chain and skips the default dispatch path; any handler error
/// falls back to the built-in path by treating it as a pass.
pub fn apply_cli_input_chain(
    initial: &str,
    outcomes: impl IntoIterator<Item = Result<CliInputStep, String>>,
) -> (String, Option<String>) {
    let mut text = initial.to_string();
    for outcome in outcomes {
        match outcome.unwrap_or(CliInputStep::Pass) {
            CliInputStep::Pass => {}
            CliInputStep::Rewrite(next) => text = next,
            CliInputStep::Takeover(echo) => return (text, Some(echo)),
        }
    }
    (text, None)
}

/// One plugin palette row: display label, description and group follow
/// the builtin row conventions; the id routes execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPaletteRow {
    pub id: String,
    pub label: String,
    pub description: String,
    pub group: String,
}

/// Plugin palette rows in registration order for shells that render
/// builtin and plugin rows through one list.
pub fn plugin_palette_rows(plugins: &CommandRegistry) -> Vec<PluginPaletteRow> {
    plugins
        .palette()
        .map(|command| PluginPaletteRow {
            id: command.id.clone(),
            label: command.palette_label(),
            description: command.description.clone(),
            group: command.group.clone(),
        })
        .collect()
}

/// One selectable palette row: a builtin command or a plugin command by
/// index into the shell-held plugin list. Shells keep one index space
/// over the combined rows so pointer hits and keyboard selection agree.
#[derive(Debug, Clone, Copy)]
pub enum PalettePick {
    Builtin(&'static CommandSpec),
    Plugin(usize),
}

/// Whether a plugin command matches a palette filter needle: title, id,
/// description or any slash spelling contains the needle
/// (case-insensitive). Empty needles match everything.
pub fn plugin_matches_filter(command: &RuntimeCommand, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    command.title.to_lowercase().contains(&needle)
        || command.id.to_lowercase().contains(&needle)
        || command.description.to_lowercase().contains(&needle)
        || command
            .slash_names()
            .iter()
            .any(|name| name.to_lowercase().contains(&needle))
}

fn slash_suggestions_inner(typed: &str, limit: usize) -> Vec<String> {
    let needle = typed.trim().trim_start_matches('/').to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u8, bool, &'static str)> = Vec::new();
    for spec in COMMANDS {
        let Some(slash) = spec.slash else {
            continue;
        };
        let mut best: Option<(u8, usize)> = None;
        for name in std::iter::once(slash.name).chain(slash.aliases.iter().copied()) {
            let lower = name.to_lowercase();
            let prefix = lower.starts_with(&needle);
            let distance = edit_distance(&needle, &lower);
            if prefix || distance <= 2 {
                let rank = usize::from(!prefix);
                let candidate = (distance.min(u8::MAX as usize) as u8, rank);
                if best.is_none_or(|current| candidate < current) {
                    best = Some(candidate);
                }
            }
        }
        if let Some((distance, rank)) = best {
            scored.push((distance, rank == 0, slash.name));
        }
    }
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)).then(a.2.cmp(b.2)));
    let mut names: Vec<String> = Vec::new();
    for (_, _, name) in scored {
        let formatted = format!("/{name}");
        if !names.contains(&formatted) {
            names.push(formatted);
        }
        if names.len() == limit {
            break;
        }
    }
    names
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ac) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, bc) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ac != bc);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// One help row: the chord text and what it runs.
#[derive(Debug, Clone)]
pub struct HelpRow {
    pub keys: String,
    pub title: &'static str,
}

/// One help row for a plugin command: owned strings because plugin
/// titles only exist at runtime. `keys` carries the slash spelling plus
/// the display-only key hint; `title` carries the origin suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginHelpRow {
    pub keys: String,
    pub title: String,
}

/// Plugin commands grouped by their own group, in registration order.
/// Titles carry the declaration origin so shadowing stays visible.
pub fn plugin_help_sections(plugins: &[RuntimeCommand]) -> Vec<(String, Vec<PluginHelpRow>)> {
    let mut sections: Vec<(String, Vec<PluginHelpRow>)> = Vec::new();
    for command in plugins {
        let mut keys = command.palette_label();
        if let Some(hint) = command.key_hint.as_deref() {
            let hint = hint.trim();
            if !hint.is_empty() {
                keys.push_str(" (");
                keys.push_str(hint);
                keys.push(')');
            }
        }
        let origin = match command.origin {
            CliCommandOrigin::Local => "local",
            CliCommandOrigin::Snapshot => "server",
        };
        let position = sections
            .iter()
            .position(|(group, _)| group == &command.group)
            .unwrap_or_else(|| {
                sections.push((command.group.clone(), Vec::new()));
                sections.len() - 1
            });
        sections[position].1.push(PluginHelpRow {
            keys,
            title: format!("{} [{origin} \u{00b7} Planned]", command.title),
        });
    }
    sections
}

/// Command help grouped by command group, followed by the leader section.
pub fn help_sections() -> Vec<(&'static str, Vec<HelpRow>)> {
    let mut sections: Vec<(&'static str, Vec<HelpRow>)> = Vec::new();
    for spec in COMMANDS {
        if spec.id.starts_with("ui.") || spec.id.starts_with("question.") {
            continue;
        }
        let mut keys: Vec<String> = Vec::new();
        for scope in spec.scopes {
            if scope.context != KeymapContext::Global {
                continue;
            }
            for key in scope.keys {
                let text = key.describe();
                if !keys.contains(&text) {
                    keys.push(text);
                }
            }
        }
        if let Some(slash) = spec.slash {
            let mut text = format!("/{}", slash.name);
            if !slash.argument.is_empty() {
                text.push(' ');
                text.push_str(slash.argument);
            }
            keys.push(text);
        }
        if keys.is_empty() {
            continue;
        }
        let position = sections
            .iter()
            .position(|(group, _)| *group == spec.group)
            .unwrap_or_else(|| {
                sections.push((spec.group, Vec::new()));
                sections.len() - 1
            });
        sections[position].1.push(HelpRow {
            keys: keys.join(" / "),
            title: spec.title,
        });
    }
    let leader_rows: Vec<HelpRow> = COMMANDS
        .iter()
        .filter_map(|spec| {
            spec.leader.first().map(|key| HelpRow {
                keys: format!("{} {}", LEADER.describe(), key.describe()),
                title: spec.title,
            })
        })
        .collect();
    if !leader_rows.is_empty() {
        sections.push(("Leader", leader_rows));
    }
    sections
}

/// One-line key hints for the commands scoped to `context`, in registry
/// order. Numbered pick bindings collapse into a single range hint.
pub fn hint_line(context: KeymapContext) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut has_picks = false;
    for spec in COMMANDS {
        let Some(scope) = spec.scopes.iter().find(|scope| scope.context == context) else {
            continue;
        };
        let Some(key) = scope.keys.first() else {
            continue;
        };
        if spec.id.starts_with("question.pick.") {
            has_picks = true;
            continue;
        }
        parts.push(format!("{} {}", key.describe(), spec.title));
    }
    if has_picks {
        parts.push("1-9 Pick option".to_string());
    }
    parts.join(" · ")
}

/// A leader chord entry: the keys after the leader plus the command.
#[derive(Debug, Clone, Copy)]
pub struct LeaderBinding {
    pub keys: &'static [Key],
    pub command: &'static CommandSpec,
}

/// Resolve leader chords and describe the available continuations.
#[derive(Debug, Clone)]
pub struct SequenceMap {
    leader: Key,
    timeout_ms: u64,
    bindings: Vec<LeaderBinding>,
}

impl SequenceMap {
    pub fn new(leader: Key, timeout_ms: u64) -> Self {
        let bindings = COMMANDS
            .iter()
            .filter(|spec| !spec.leader.is_empty())
            .map(|spec| LeaderBinding {
                keys: spec.leader,
                command: spec,
            })
            .collect();
        Self {
            leader,
            timeout_ms,
            bindings,
        }
    }

    pub fn builtin() -> Self {
        Self::new(LEADER, LEADER_TIMEOUT_MS)
    }

    pub fn leader(&self) -> Key {
        self.leader
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    pub fn is_leader(&self, key: Key) -> bool {
        key == self.leader
    }

    /// The command whose leader chord is exactly `keys`.
    pub fn resolve(&self, keys: &[Key]) -> Option<&'static CommandSpec> {
        if keys.is_empty() {
            return None;
        }
        self.bindings
            .iter()
            .find(|binding| binding.keys == keys)
            .map(|binding| binding.command)
    }

    /// Whether `keys` is a strict prefix of a longer leader chord.
    pub fn is_prefix(&self, keys: &[Key]) -> bool {
        if keys.is_empty() {
            return !self.bindings.is_empty();
        }
        self.bindings
            .iter()
            .any(|binding| binding.keys.len() > keys.len() && binding.keys.starts_with(keys))
    }

    /// Keys available after `prefix`, with the command they run.
    pub fn continuations(&self, prefix: &[Key]) -> Vec<(Key, &'static CommandSpec)> {
        let mut out: Vec<(Key, &'static CommandSpec)> = Vec::new();
        for binding in &self.bindings {
            if binding.keys.len() <= prefix.len() || !binding.keys.starts_with(prefix) {
                continue;
            }
            let next = binding.keys[prefix.len()];
            if out.iter().any(|(key, _)| *key == next) {
                continue;
            }
            out.push((next, binding.command));
        }
        out
    }

    /// One-line which-key hint for the current prefix.
    pub fn which_key(&self, prefix: &[Key]) -> String {
        let entries = self.continuations(prefix);
        if entries.is_empty() {
            return format!("{}: no matching command", self.leader.describe());
        }
        let body = entries
            .iter()
            .map(|(key, spec)| format!("{} {}", key.describe(), spec.title))
            .collect::<Vec<_>>()
            .join(" · ");
        format!("{}: {}", self.leader.describe(), body)
    }
}

/// Keys typed after the leader is pressed.
#[derive(Debug, Clone)]
pub struct PendingSequence {
    keys: Vec<Key>,
    started_ms: u64,
}

impl PendingSequence {
    pub fn start(now_ms: u64) -> Self {
        Self {
            keys: Vec::new(),
            started_ms: now_ms,
        }
    }

    pub fn push(&mut self, key: Key) {
        self.keys.push(key);
    }

    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    pub fn is_expired(&self, now_ms: u64, timeout_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) > timeout_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_slash_names_are_unique() {
        let mut ids: Vec<&str> = COMMANDS.iter().map(|spec| spec.id).collect();
        ids.sort_unstable();
        let count = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), count, "command ids must be unique");

        let mut slash_names: Vec<&str> = COMMANDS
            .iter()
            .flat_map(|spec| {
                spec.slash.iter().flat_map(|slash| {
                    std::iter::once(slash.name).chain(slash.aliases.iter().copied())
                })
            })
            .collect();
        slash_names.sort_unstable();
        let count = slash_names.len();
        slash_names.dedup();
        assert_eq!(slash_names.len(), count, "slash names must be unique");
    }

    #[test]
    fn palette_commands_have_slash_names() {
        for spec in palette_commands() {
            assert!(
                spec.slash.is_some(),
                "palette command {} needs a slash name",
                spec.id
            );
        }
    }

    #[test]
    fn scope_keys_do_not_collide_within_a_context() {
        for (index, spec) in COMMANDS.iter().enumerate() {
            for scope in spec.scopes {
                for key in scope.keys {
                    for other in COMMANDS.iter().skip(index + 1) {
                        for other_scope in other.scopes {
                            if other_scope.context != scope.context {
                                continue;
                            }
                            assert!(
                                !other_scope.keys.contains(key),
                                "{} and {} both bind {:?} in {:?}",
                                spec.id,
                                other.id,
                                key,
                                scope.context
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn slash_lookup_accepts_names_aliases_and_leading_slash() {
        assert_eq!(
            lookup_slash("/model").map(|spec| spec.id),
            Some("session.model")
        );
        assert_eq!(lookup_slash("m").map(|spec| spec.id), Some("session.model"));
        assert_eq!(lookup_slash("exit").map(|spec| spec.id), Some("app.quit"));
        assert!(lookup_slash("nope").is_none());
        assert!(lookup_slash("/").is_none());
    }

    #[test]
    fn unknown_slash_commands_suggest_neighbours() {
        let suggestions = slash_suggestions("modl", 3);
        assert!(suggestions.contains(&"/model".to_string()));
        assert!(slash_suggestions("zzzz", 3).is_empty());
    }

    #[test]
    fn leader_sequence_resolves_prefix_and_hint() {
        let map = SequenceMap::builtin();
        assert!(map.is_leader(LEADER));
        assert!(map.is_prefix(&[]));
        assert_eq!(
            map.resolve(&[key(CKey::Char('n'))]).map(|spec| spec.id),
            Some("session.new")
        );
        assert!(map.which_key(&[]).contains("New session"));
        assert!(map.which_key(&[]).starts_with("Ctrl-w"));
    }

    #[test]
    fn pending_sequence_expires_after_the_timeout() {
        let pending = PendingSequence::start(1_000);
        assert!(!pending.is_expired(2_500, LEADER_TIMEOUT_MS));
        assert!(pending.is_expired(3_500, LEADER_TIMEOUT_MS));
    }

    #[test]
    fn help_sections_cover_app_and_leader() {
        let sections = help_sections();
        assert!(sections.iter().any(|(group, _)| *group == "App"));
        assert!(sections.iter().any(|(group, _)| *group == "Leader"));
    }

    fn plugin_command(id: &str, slash: &str) -> RuntimeCommand {
        RuntimeCommand {
            id: id.to_string(),
            title: "Run review".to_string(),
            group: "Review".to_string(),
            description: "Review the current diff".to_string(),
            slash_name: Some(slash.to_string()),
            slash_aliases: vec!["rev".to_string()],
            slash_argument: "[path]".to_string(),
            palette: true,
            key_hint: None,
            key_binding: None,
            origin: wf_types::cli::CliCommandOrigin::Snapshot,
            when: wf_types::cli::CliCommandCondition::default(),
        }
    }

    #[test]
    fn runtime_registry_refuses_duplicate_ids() {
        let mut registry = CommandRegistry::new();
        registry
            .register(plugin_command("review.run", "review"))
            .unwrap();
        assert!(registry
            .register(plugin_command("review.run", "other"))
            .is_err());
        assert!(registry.unregister("review.run"));
        assert!(!registry.unregister("review.run"));
        registry
            .register(plugin_command("review.run", "review"))
            .unwrap();
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn merged_lookup_prefers_builtin_over_plugin_shadow() {
        let mut plugins = CommandRegistry::new();
        plugins
            .register(plugin_command("review.run", "review"))
            .unwrap();
        plugins
            .register(plugin_command("model.alt", "model"))
            .unwrap();
        // Plugin-only name resolves to the plugin command.
        assert!(matches!(
            lookup_slash_with("/review", &plugins),
            Some(SlashHit::Plugin(command)) if command.id == "review.run"
        ));
        assert!(matches!(
            lookup_slash_with("rev", &plugins),
            Some(SlashHit::Plugin(command)) if command.id == "review.run"
        ));
        // An exact builtin collision keeps the builtin.
        assert!(matches!(
            lookup_slash_with("/model", &plugins),
            Some(SlashHit::Builtin(spec)) if spec.id == "session.model"
        ));
        assert!(lookup_slash_with("/nope", &plugins).is_none());
    }

    #[test]
    fn merged_suggestions_include_plugin_names() {
        let mut plugins = CommandRegistry::new();
        plugins
            .register(plugin_command("review.run", "review"))
            .unwrap();
        let suggestions = slash_suggestions_with("revie", 5, &plugins);
        assert!(suggestions.contains(&"/review".to_string()));
        let builtin_only = slash_suggestions("revie", 5);
        assert!(!builtin_only.contains(&"/review".to_string()));
    }

    #[test]
    fn plugin_palette_rows_follow_registration_order() {
        let mut plugins = CommandRegistry::new();
        plugins
            .register(plugin_command("review.run", "review"))
            .unwrap();
        let mut hidden = plugin_command("quiet.clean", "clean");
        hidden.palette = false;
        plugins.register(hidden).unwrap();
        let rows = plugin_palette_rows(&plugins);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "review.run");
        assert_eq!(rows[0].label, "/review [path]");
    }

    #[test]
    fn runtime_command_round_trips_through_json() {
        let command = plugin_command("review.run", "review");
        let value = serde_json::to_value(&command).expect("serializes");
        let back: RuntimeCommand = serde_json::from_value(value).expect("deserializes");
        assert_eq!(command, back);
        assert_eq!(back.palette_label(), "/review [path]");
        assert_eq!(back.slash_names(), vec!["review", "rev"]);
    }

    fn snapshot_view(id: &str, slash: Option<&str>) -> wf_types::cli::CliCommandView {
        wf_types::cli::CliCommandView {
            id: id.to_string(),
            title: "Run review".to_string(),
            group: "Review".to_string(),
            description: "Review the current diff".to_string(),
            slash_name: slash.map(str::to_string),
            slash_aliases: Vec::new(),
            slash_argument: String::new(),
            palette: true,
            key_hint: None,
            key_binding: None,
            when: wf_types::cli::CliCommandCondition::default(),
        }
    }

    #[test]
    fn from_view_accepts_valid_snapshot_entries() {
        use wf_types::cli::CliCommandOrigin;
        let command = RuntimeCommand::from_view(
            &snapshot_view("review.run", Some("review")),
            CliCommandOrigin::Snapshot,
        )
        .expect("valid view converts");
        assert_eq!(command.id, "review.run");
        assert_eq!(command.origin, CliCommandOrigin::Snapshot);
        let local = RuntimeCommand::from_view(
            &snapshot_view("local.fix", Some("fix")),
            CliCommandOrigin::Local,
        )
        .expect("valid view converts");
        assert_eq!(local.origin, CliCommandOrigin::Local);
    }

    #[test]
    fn from_view_rejects_unroutable_entries() {
        use wf_types::cli::CliCommandOrigin;
        assert!(RuntimeCommand::from_view(
            &snapshot_view("", Some("review")),
            CliCommandOrigin::Snapshot,
        )
        .is_none());
        assert!(RuntimeCommand::from_view(
            &snapshot_view("bad id", Some("review")),
            CliCommandOrigin::Snapshot,
        )
        .is_none());
        let mut slashed = snapshot_view("review.run", Some("/review"));
        assert!(RuntimeCommand::from_view(&slashed, CliCommandOrigin::Snapshot).is_none());
        slashed = snapshot_view("review.run", None);
        assert!(
            RuntimeCommand::from_view(&slashed, CliCommandOrigin::Snapshot).is_none(),
            "palette rows without a slash name stay uninvokable"
        );
        let mut aliased = snapshot_view("review.run", Some("review"));
        aliased.slash_aliases.push("has space".to_string());
        assert!(RuntimeCommand::from_view(&aliased, CliCommandOrigin::Snapshot).is_none());
    }

    #[test]
    fn plugin_help_sections_group_and_mark_origin() {
        let mut first = plugin_command("review.run", "review");
        first.origin = wf_types::cli::CliCommandOrigin::Local;
        let sections = plugin_help_sections(&[first]);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].0, "Review");
        assert_eq!(sections[0].1.len(), 1);
        assert!(sections[0].1[0].keys.contains("/review"));
        assert!(sections[0].1[0].title.contains("[local \u{00b7} Planned]"));
    }

    #[test]
    fn plugin_completion_first_hit_follows_source_order() {
        let sources = vec![
            wf_types::cli::CliCompletionSource {
                id: "review.paths".to_string(),
                trigger_chars: vec!["#".to_string()],
                items: vec![
                    wf_types::cli::CliCompletionItem {
                        value: "#review-a".to_string(),
                        label: None,
                        description: None,
                    },
                    wf_types::cli::CliCompletionItem {
                        value: "#review-b".to_string(),
                        label: None,
                        description: None,
                    },
                ],
            },
            wf_types::cli::CliCompletionSource {
                id: "review.slash".to_string(),
                trigger_chars: vec!["/".to_string()],
                items: vec![wf_types::cli::CliCompletionItem {
                    value: "/review".to_string(),
                    label: None,
                    description: None,
                }],
            },
        ];
        assert_eq!(
            plugin_completion_suggestion("#review", &sources).as_deref(),
            Some("#review-")
        );
        assert_eq!(
            plugin_completion_suggestion("/rev", &sources).as_deref(),
            Some("/review")
        );
        assert_eq!(plugin_completion_suggestion("hi", &sources), None);
        assert_eq!(plugin_completion_suggestion("#a b", &sources), None);
    }

    #[test]
    fn cli_input_chain_rewrite_and_takeover_skip_default() {
        let (text, echo) = apply_cli_input_chain(
            "/rev",
            [
                Ok(CliInputStep::Rewrite("/review".to_string())),
                Ok(CliInputStep::Pass),
            ],
        );
        assert_eq!(text, "/review");
        assert_eq!(echo, None);
        let (text, echo) = apply_cli_input_chain(
            "/rev",
            [
                Ok(CliInputStep::Rewrite("/review".to_string())),
                Ok(CliInputStep::Takeover("done".to_string())),
            ],
        );
        assert_eq!(text, "/review");
        assert_eq!(echo.as_deref(), Some("done"));
        let (text, echo) = apply_cli_input_chain("/rev", [Err("boom".to_string())]);
        assert_eq!(text, "/rev");
        assert_eq!(echo, None);
    }

    #[test]
    fn connection_overlay_condition_filters_dispatch() {
        let mut gated = plugin_command("review.run", "review");
        gated.when.require_connected = true;
        assert!(!gated.matches_connection_overlay(false, false));
        assert!(gated.matches_connection_overlay(true, false));
        gated.when.require_connected = false;
        gated.when.hide_when_overlay = true;
        assert!(!gated.matches_connection_overlay(true, true));
        assert!(gated.matches_connection_overlay(true, false));
    }
}
