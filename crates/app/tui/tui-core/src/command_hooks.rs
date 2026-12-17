//! Read-only observation hooks on the command dispatch path.
//!
//! Plugins observe a builtin command before and after it runs: the id, the
//! origin of the invocation (key, palette or slash) and an argument summary.
//! Hooks cannot veto, rewrite or cancel; a plugin that needs different
//! behavior contributes its own command. Observation is default-off and
//! explicitly enabled per hook id, matching the existing hook permission
//! model. The types here are pure state logic: no terminal or async types.

use std::collections::HashMap;

use crate::command::by_id;
use crate::keymap::Key;

/// How a command was invoked. Hooks report this for observability only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandSource {
    /// Invoked by a key chord.
    Key(Key),
    /// Invoked from the command palette.
    Palette,
    /// Invoked by a typed slash command.
    Slash,
}

/// The phase of a command execution a hook observes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookPhase {
    /// Before the command body runs.
    Before,
    /// After the command body ran.
    After,
}

/// An immutable observation of one command execution event. Arguments are
/// summarized as literal text; no plugin receives a mutable handle to state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandHookEvent {
    pub phase: HookPhase,
    pub command_id: String,
    pub source: CommandSource,
    pub argument_summary: String,
}

impl CommandHookEvent {
    pub fn new(
        phase: HookPhase,
        command_id: impl Into<String>,
        source: CommandSource,
        argument_summary: impl Into<String>,
    ) -> Self {
        Self {
            phase,
            command_id: command_id.into(),
            source,
            argument_summary: argument_summary.into(),
        }
    }
}

/// A read-only observer callback. Returns nothing: it cannot alter dispatch.
pub type CommandHook = dyn Fn(&CommandHookEvent) + Send + Sync;

/// Registry of enabled command hooks keyed by plugin/contribution id.
///
/// Hooks are disabled until explicitly installed, so adding this registry
/// to a shell changes nothing until a plugin opts in.
#[derive(Default)]
pub struct CommandHookRegistry {
    hooks: Vec<(String, Box<CommandHook>)>,
    /// Only command ids that exist in the builtin table are observable;
    /// plugin commands may opt in by registering their id here.
    observable: HashMap<String, bool>,
}

impl CommandHookRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable observation for a command id. Unknown builtin ids are ignored
    /// unless explicitly allowed, so a stale hook cannot observe a command
    /// that no longer exists.
    pub fn observe(&mut self, command_id: &str) -> bool {
        if by_id(command_id).is_none() {
            return false;
        }
        self.observable.insert(command_id.to_string(), true);
        true
    }

    /// Enable observation for an owned plugin command id.
    pub fn observe_plugin(&mut self, command_id: &str) {
        self.observable.insert(command_id.to_string(), true);
    }

    /// Stop observing a command id.
    pub fn stop_observing(&mut self, command_id: &str) {
        self.observable.remove(command_id);
    }

    /// Install a hook under `id`. Reinstalling the same id replaces the
    /// callback so activation refreshes rather than duplicates.
    pub fn install(&mut self, id: impl Into<String>, hook: Box<CommandHook>) {
        let id = id.into();
        if let Some(slot) = self.hooks.iter_mut().find(|(key, _)| key == &id) {
            slot.1 = hook;
        } else {
            self.hooks.push((id, hook));
        }
    }

    /// Remove every hook owned by `id`, used on plugin deactivation.
    pub fn uninstall(&mut self, id: &str) -> usize {
        let before = self.hooks.len();
        self.hooks.retain(|(key, _)| key != id);
        before - self.hooks.len()
    }

    /// Whether a command currently has observation enabled.
    pub fn is_observing(&self, command_id: &str) -> bool {
        self.observable.get(command_id).copied().unwrap_or(false)
    }

    /// Emit one phase event to all installed hooks when the command is
    /// observable. Hooks are read-only: their return value is ignored and
    /// a panic in one hook cannot be caught here, so callbacks must be
    /// defensive. Returns the number of hooks notified.
    pub fn emit(&self, event: &CommandHookEvent) -> usize {
        if !self.is_observing(&event.command_id) {
            return 0;
        }
        for (_, hook) in &self.hooks {
            hook(event);
        }
        self.hooks.len()
    }

    /// Convenience pairing of before and after events for one execution.
    pub fn emit_execution(
        &self,
        command_id: &str,
        source: CommandSource,
        argument_summary: &str,
    ) -> usize {
        let before = CommandHookEvent::new(HookPhase::Before, command_id, source, argument_summary);
        let after = CommandHookEvent::new(HookPhase::After, command_id, source, argument_summary);
        self.emit(&before) + self.emit(&after)
    }

    pub fn hook_count(&self) -> usize {
        self.hooks.len()
    }

    pub fn observable_count(&self) -> usize {
        self.observable.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::CKey;
    use std::sync::{Arc, Mutex};

    #[test]
    fn unknown_builtin_id_cannot_be_observed() {
        let mut registry = CommandHookRegistry::new();
        assert!(!registry.observe("ghost.command"));
        assert!(!registry.is_observing("ghost.command"));
        assert!(registry.observe("app.quit"));
        assert!(registry.is_observing("app.quit"));
    }

    #[test]
    fn hooks_are_silent_until_enabled() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let mut registry = CommandHookRegistry::new();
        registry.install(
            "p.logger",
            Box::new(move |event| {
                capture.lock().expect("capture lock").push(event.phase);
            }),
        );
        let event =
            CommandHookEvent::new(HookPhase::Before, "app.quit", CommandSource::Palette, "");
        assert_eq!(registry.emit(&event), 0);
        assert!(seen.lock().expect("seen lock").is_empty());

        registry.observe("app.quit");
        assert_eq!(registry.emit(&event), 1);
        assert_eq!(
            seen.lock().expect("seen lock").as_slice(),
            &[HookPhase::Before]
        );
    }

    #[test]
    fn emit_execution_reports_before_then_after() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let mut registry = CommandHookRegistry::new();
        registry.install(
            "p.logger",
            Box::new(move |event| {
                capture
                    .lock()
                    .expect("capture lock")
                    .push((event.phase, event.source));
            }),
        );
        registry.observe("app.help");
        let source = CommandSource::Key(Key::plain(CKey::Char('?')));
        let notified = registry.emit_execution("app.help", source, "");
        assert_eq!(notified, 2);
        assert_eq!(
            seen.lock().expect("seen lock").as_slice(),
            &[(HookPhase::Before, source), (HookPhase::After, source),]
        );
    }

    #[test]
    fn uninstall_removes_hook_and_reinstall_replaces_it() {
        let mut registry = CommandHookRegistry::new();
        registry.install("p.logger", Box::new(|_| {}));
        registry.install("p.logger", Box::new(|_| {}));
        assert_eq!(registry.hook_count(), 1);
        assert_eq!(registry.uninstall("p.logger"), 1);
        assert_eq!(registry.hook_count(), 0);
    }

    #[test]
    fn plugin_ids_can_be_observed() {
        let mut registry = CommandHookRegistry::new();
        registry.observe_plugin("review.run");
        assert!(registry.is_observing("review.run"));
        registry.stop_observing("review.run");
        assert!(!registry.is_observing("review.run"));
    }
}
