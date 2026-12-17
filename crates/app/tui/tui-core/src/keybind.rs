//! Layered key-binding assembly shared by settings overrides and plugin
//! contributions (K1/K2 of the TUI interaction plan).
//!
//! All bindings resolve by command id through the same entry point, so a
//! settings file and a plugin snapshot cannot silently fork into two binding
//! mechanisms. Layers stack in a fixed order: builtin defaults at the base,
//! then config overrides, then plugin contributions, then runtime overrides.
//! A builtin always wins a key collision, but a shadowed non-builtin binding
//! is retained and reported instead of being dropped without a trace.
//!
//! This is pure state logic: the shell feeds it parsed declarations and
//! renders its reports; no terminal or UI types appear here.

use std::collections::HashMap;

use crate::command::{by_id, scoped_command};
use crate::keymap::{parse_chord, parse_context, Key, KeymapContext};

/// Where a binding was declared. Ordering follows resolution priority: a
/// higher source overrides a lower one, except that builtins always win an
/// exact key collision with a non-builtin source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BindingSource {
    Builtin,
    Config,
    Plugin,
    Runtime,
}

/// One layered binding: a key in a context routed to a command id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingEntry {
    pub source: BindingSource,
    pub context: KeymapContext,
    pub key: Key,
    pub command_id: String,
    /// Owning plugin id when `source` is [`BindingSource::Plugin`].
    pub plugin_id: Option<String>,
}

impl BindingEntry {
    /// Build a plugin binding entry from a snapshot declaration. The chord
    /// and context are re-parsed here so a bad wire payload fails per entry.
    pub fn from_plugin(
        plugin_id: &str,
        command_id: &str,
        chord: &str,
        context: Option<&str>,
    ) -> Result<Self, String> {
        let key = parse_chord(chord)
            .ok_or_else(|| format!("invalid key chord '{chord}' for command '{command_id}'"))?;
        let context = parse_context(context)
            .ok_or_else(|| format!("invalid key context for command '{command_id}'"))?;
        Ok(Self {
            source: BindingSource::Plugin,
            context,
            key,
            command_id: command_id.to_string(),
            plugin_id: Some(plugin_id.to_string()),
        })
    }

    /// Build a settings-file binding entry.
    pub fn from_config(context: KeymapContext, key: Key, command_id: &str) -> Self {
        Self {
            source: BindingSource::Config,
            context,
            key,
            command_id: command_id.to_string(),
            plugin_id: None,
        }
    }

    /// Build a transient runtime binding entry.
    pub fn from_runtime(context: KeymapContext, key: Key, command_id: &str) -> Self {
        Self {
            source: BindingSource::Runtime,
            context,
            key,
            command_id: command_id.to_string(),
            plugin_id: None,
        }
    }
}

/// Result of installing one binding. A shadowed binding is kept for
/// inspection and reported, never dropped silently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    /// A builtin already owns `(context, key)`; the declaration is recorded
    /// as shadowed and the builtin stays active.
    ShadowedByBuiltin {
        winner: String,
    },
    /// A same-or-higher source already owns the key; the lower declaration
    /// is recorded as shadowed.
    ShadowedBySource {
        winner: BindingSource,
        command_id: String,
    },
    /// The command id does not resolve to a builtin or a registered plugin.
    UnknownCommand,
}

/// What a key resolves to after layering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBinding {
    pub context: KeymapContext,
    pub key: Key,
    pub command_id: String,
    pub source: BindingSource,
    /// Shadowed declarations on the same key, highest priority first.
    pub shadowed: Vec<BindingEntry>,
}

/// Registry of layered bindings keyed by `(context, key)`.
///
/// Insertion order within one source is preserved so equal-priority
/// collisions resolve deterministically: the first declaration wins.
#[derive(Debug, Default)]
pub struct KeyBindingOverlay {
    entries: HashMap<(KeymapContext, Key), Vec<BindingEntry>>,
    /// Registered plugin command ids; a plugin binding cannot bind an id
    /// that was never registered.
    plugin_commands: Vec<String>,
}

impl KeyBindingOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a plugin command id as a bindable target. Call this before
    /// installing that plugin's key contributions.
    pub fn register_plugin_command(&mut self, command_id: &str) {
        if !self.plugin_commands.iter().any(|id| id == command_id) {
            self.plugin_commands.push(command_id.to_string());
        }
    }

    fn is_known_command(&self, command_id: &str) -> bool {
        by_id(command_id).is_some() || self.plugin_commands.iter().any(|id| id == command_id)
    }

    /// Install one binding entry. Every declaration is retained even when
    /// shadowed, so a notice can explain the conflict. The return value
    /// describes the state at install time; later higher-priority entries
    /// may shadow it further, which [`Self::resolve`] reflects.
    pub fn install(&mut self, entry: BindingEntry) -> InstallOutcome {
        if !self.is_known_command(&entry.command_id) {
            return InstallOutcome::UnknownCommand;
        }
        let outcome = {
            let bucket = self.entries.entry((entry.context, entry.key)).or_default();
            let builtin = builtin_owner(entry.context, entry.key);
            // A plugin contribution never takes a builtin-owned key; the
            // builtin wins and the plugin key stays visible as shadowed.
            if entry.source == BindingSource::Plugin {
                if let Some(spec) = builtin {
                    let winner = spec.id.to_string();
                    bucket.push(entry);
                    return InstallOutcome::ShadowedByBuiltin { winner };
                }
            }
            let blocked =
                |slot: &&BindingEntry| slot.source == BindingSource::Plugin && builtin.is_some();
            if let Some(active) = bucket
                .iter()
                .filter(|slot| !blocked(slot))
                .find(|slot| slot.source >= entry.source)
            {
                InstallOutcome::ShadowedBySource {
                    winner: active.source,
                    command_id: active.command_id.clone(),
                }
            } else {
                InstallOutcome::Installed
            }
        };
        if outcome == InstallOutcome::Installed {
            self.entries
                .entry((entry.context, entry.key))
                .or_default()
                .push(entry);
        } else if let InstallOutcome::ShadowedBySource { .. } = outcome {
            self.entries
                .entry((entry.context, entry.key))
                .or_default()
                .push(entry);
        }
        outcome
    }

    /// Resolve the active binding for `(context, key)`.
    ///
    /// Precedence follows the declared layer order (builtin < config <
    /// plugin < runtime). Two rules refine it: a builtin always wins a key
    /// collision with a plugin contribution, and config/runtime overrides
    /// may deliberately replace a builtin chord. A plugin entry blocked by
    /// a builtin is excluded from the candidates but stays visible as
    /// shadowed, so it cannot accidentally suppress a config override.
    pub fn resolve(&self, context: KeymapContext, key: Key) -> Option<ResolvedBinding> {
        let bucket = self.entries.get(&(context, key));
        let builtin = builtin_owner(context, key);
        let blocked =
            |entry: &&BindingEntry| entry.source == BindingSource::Plugin && builtin.is_some();
        let mut candidates: Vec<&BindingEntry> = bucket
            .map(|entries| entries.iter().filter(|entry| !blocked(entry)).collect())
            .unwrap_or_default();
        // Higher source first; within one source the first declared wins.
        candidates.sort_by_key(|entry| std::cmp::Reverse(entry.source));

        let active = candidates.first().copied();
        if active.is_none() {
            let spec = builtin?;
            let shadowed = bucket
                .map(|entries| entries.iter().map(|entry| (*entry).clone()).collect())
                .unwrap_or_default();
            return Some(ResolvedBinding {
                context,
                key,
                command_id: spec.id.to_string(),
                source: BindingSource::Builtin,
                shadowed,
            });
        }

        let active = active.expect("candidate exists");
        let shadowed = bucket
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        entry.command_id != active.command_id || entry.source != active.source
                    })
                    .map(|entry| (*entry).clone())
                    .collect()
            })
            .unwrap_or_default();
        Some(ResolvedBinding {
            context,
            key,
            command_id: active.command_id.clone(),
            source: active.source,
            shadowed,
        })
    }

    /// Which layer currently owns `(context, key)`.
    pub fn source_of(&self, context: KeymapContext, key: Key) -> Option<BindingSource> {
        self.resolve(context, key).map(|binding| binding.source)
    }

    /// Remove every binding contributed by a plugin id. Returns how many
    /// entries were removed so deactivation can report a residue check.
    pub fn remove_plugin(&mut self, plugin_id: &str) -> usize {
        let mut removed = 0usize;
        for bucket in self.entries.values_mut() {
            let before = bucket.len();
            bucket.retain(|entry| entry.plugin_id.as_deref() != Some(plugin_id));
            removed += before - bucket.len();
        }
        self.entries.retain(|_, bucket| !bucket.is_empty());
        self.plugin_commands
            .retain(|id| !id.starts_with(&format!("{plugin_id}.")));
        removed
    }

    /// All shadowed declarations across the overlay, for notices and the
    /// key-inspection view. Sorted by source then command id for stable logs.
    pub fn shadowed(&self) -> Vec<&BindingEntry> {
        let mut out: Vec<&BindingEntry> = self
            .entries
            .values()
            .flat_map(|bucket| bucket.iter())
            .filter(|entry| {
                self.resolve(entry.context, entry.key)
                    .is_some_and(|active| {
                        active.command_id != entry.command_id || active.source != entry.source
                    })
            })
            .collect();
        out.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then(a.command_id.cmp(&b.command_id))
        });
        out
    }

    /// Total number of declarations, active and shadowed.
    pub fn len(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The builtin command that owns `key` in `context`, if any. A global
/// builtin scope applies in every context, mirroring keymap resolution.
fn builtin_owner(context: KeymapContext, key: Key) -> Option<&'static crate::command::CommandSpec> {
    scoped_command(context, key).or_else(|| scoped_command(KeymapContext::Global, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::CKey;

    fn plugin(plugin_id: &str, command_id: &str, chord: &str) -> BindingEntry {
        BindingEntry::from_plugin(plugin_id, command_id, chord, Some("global")).expect("entry")
    }

    #[test]
    fn builtin_wins_a_key_collision_and_shadow_stays_visible() {
        let mut overlay = KeyBindingOverlay::new();
        // app.help is a builtin on '?' in the global context.
        overlay.register_plugin_command("p.help");
        let outcome = overlay.install(plugin("p", "p.help", "?"));
        assert_eq!(
            outcome,
            InstallOutcome::ShadowedByBuiltin {
                winner: "app.help".to_string()
            }
        );
        let resolved = overlay
            .resolve(KeymapContext::Global, Key::plain(CKey::Char('?')))
            .expect("key resolves");
        assert_eq!(resolved.command_id, "app.help");
        assert_eq!(resolved.shadowed.len(), 1);
        assert_eq!(resolved.shadowed[0].command_id, "p.help");
        assert_eq!(overlay.shadowed().len(), 1);
    }

    #[test]
    fn plugin_key_becomes_active_when_no_builtin_owns_it() {
        let mut overlay = KeyBindingOverlay::new();
        overlay.register_plugin_command("p.review");
        assert_eq!(
            overlay.install(plugin("p", "p.review", "ctrl+r")),
            InstallOutcome::Installed
        );
        let resolved = overlay
            .resolve(KeymapContext::Global, Key::ctrl(CKey::Char('r')))
            .expect("key resolves");
        assert_eq!(resolved.command_id, "p.review");
        assert_eq!(resolved.source, BindingSource::Plugin);
        assert!(resolved.shadowed.is_empty());
    }

    #[test]
    fn config_beats_builtin_and_runtime_beats_config() {
        let mut overlay = KeyBindingOverlay::new();
        // 'j' is a builtin move-down key in the List context.
        let key = Key::plain(CKey::Char('j'));
        assert_eq!(
            overlay.install(BindingEntry::from_config(
                KeymapContext::List,
                key,
                "ui.move_prev"
            )),
            InstallOutcome::Installed
        );
        assert_eq!(
            overlay.source_of(KeymapContext::List, key),
            Some(BindingSource::Config)
        );
        assert_eq!(
            overlay.install(BindingEntry::from_runtime(
                KeymapContext::List,
                key,
                "ui.move_next"
            )),
            InstallOutcome::Installed
        );
        let resolved = overlay.resolve(KeymapContext::List, key).expect("resolves");
        assert_eq!(resolved.command_id, "ui.move_next");
        assert_eq!(resolved.source, BindingSource::Runtime);
        assert_eq!(resolved.shadowed.len(), 1);
    }

    #[test]
    fn equal_source_collision_is_shadowed_not_dropped() {
        let mut overlay = KeyBindingOverlay::new();
        overlay.register_plugin_command("p.one");
        overlay.register_plugin_command("p.two");
        assert_eq!(
            overlay.install(plugin("p", "p.one", "ctrl+t")),
            InstallOutcome::Installed
        );
        assert_eq!(
            overlay.install(plugin("p", "p.two", "ctrl+t")),
            InstallOutcome::ShadowedBySource {
                winner: BindingSource::Plugin,
                command_id: "p.one".to_string(),
            }
        );
        let resolved = overlay
            .resolve(KeymapContext::Global, Key::ctrl(CKey::Char('t')))
            .expect("resolves");
        assert_eq!(resolved.command_id, "p.one");
        assert_eq!(resolved.shadowed[0].command_id, "p.two");
    }

    #[test]
    fn config_override_beats_builtin_even_with_blocked_plugin_entry() {
        let mut overlay = KeyBindingOverlay::new();
        overlay.register_plugin_command("p.help");
        // Plugin tries to bind '?' which a builtin owns: shadowed.
        overlay.install(plugin("p", "p.help", "?"));
        let key = Key::plain(CKey::Char('?'));
        // A config override on the same key must still take effect; the
        // blocked plugin entry must not suppress it.
        assert_eq!(
            overlay.install(BindingEntry::from_config(
                KeymapContext::Global,
                key,
                "ui.move_prev"
            )),
            InstallOutcome::Installed
        );
        let resolved = overlay
            .resolve(KeymapContext::Global, key)
            .expect("resolves");
        assert_eq!(resolved.command_id, "ui.move_prev");
        assert_eq!(resolved.source, BindingSource::Config);
    }

    #[test]
    fn unknown_command_is_rejected() {
        let mut overlay = KeyBindingOverlay::new();
        let entry =
            BindingEntry::from_plugin("p", "ghost.command", "ctrl+g", None).expect("parses");
        assert_eq!(overlay.install(entry), InstallOutcome::UnknownCommand);
        assert!(overlay.is_empty());
    }

    #[test]
    fn deactivation_removes_only_that_plugins_bindings() {
        let mut overlay = KeyBindingOverlay::new();
        overlay.register_plugin_command("p.review");
        overlay.register_plugin_command("q.review");
        overlay.install(plugin("p", "p.review", "ctrl+r"));
        overlay.install(plugin("q", "q.review", "ctrl+y"));
        assert_eq!(overlay.remove_plugin("p"), 1);
        assert_eq!(overlay.len(), 1);
        assert!(overlay
            .resolve(KeymapContext::Global, Key::ctrl(CKey::Char('r')))
            .is_none());
        assert_eq!(
            overlay
                .resolve(KeymapContext::Global, Key::ctrl(CKey::Char('y')))
                .map(|binding| binding.command_id),
            Some("q.review".to_string())
        );
    }

    #[test]
    fn malformed_plugin_entry_is_rejected_before_install() {
        assert!(BindingEntry::from_plugin("p", "p.x", "ctrl++k", None).is_err());
        assert!(BindingEntry::from_plugin("p", "p.x", "ctrl+k", Some("nope")).is_err());
    }
}
