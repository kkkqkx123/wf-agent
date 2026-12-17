//! Named UI extension points and their render contract.

use ratatui::layout::Rect;
use ratatui::Frame;
use tui_style::theme::Theme;

use crate::keymap::Key;

/// Slot-local pointer position, relative to the content's assigned area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotPoint {
    pub x: u16,
    pub y: u16,
}

/// An input event delivered to slot content. Coordinates are relative to
/// the slot's area so a plugin can hit-test its own interactive elements
/// without knowing where the slot sits on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotEvent {
    /// A key press while the slot is the event target.
    Key(Key),
    /// A pointer click at a position relative to the slot area.
    Click { point: SlotPoint },
}

/// Whether a slot consumed an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotEventOutcome {
    /// The plugin handled the event; stop propagation to builtin paths.
    Consumed,
    /// The plugin ignored the event; continue normal dispatch.
    Passed,
}

/// A request a slot sends back to the host instead of mutating app state
/// directly. Slots never hold the application state: every side effect
/// travels through this reply channel, matching the "plugins work off
/// recorded contributions" ownership model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotReply {
    /// Ask the host to run a slash command.
    RunSlash(String),
    /// Ask the host for a full redraw.
    RequestRedraw,
    /// Ask the host to write a notice.
    Notify(String),
}

/// A named UI region plugins may contribute content to.
///
/// Slots are string-named rather than an enum so a new region needs no change
/// here; the associated constants cover the regions the shell exposes, and a
/// plugin may pass [`Slot::new`] for its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(&'static str);

impl Slot {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn name(self) -> &'static str {
        self.0
    }

    /// Session side panel. Contributions stack top to bottom by `order`.
    pub const SIDEBAR: Slot = Slot::new("sidebar");
    /// Composer chips contributed by plugins (slash sources, modes).
    /// Rendered as one row under the editor in key order.
    pub const COMPOSER_CHIP: Slot = Slot::new("composer.chip");
    /// Transcript entry renderers by entry kind. The first content that
    /// reports a non-zero height wins; empty means the default renderer.
    pub const TRANSCRIPT_ENTRY: Slot = Slot::new("transcript.entry");
    /// Tool call line override by tool name. Empty keeps the builtin card.
    pub const TOOL_CALL: Slot = Slot::new("tool.call");
    /// Tool result line override by tool name. Empty keeps the builtin card.
    pub const TOOL_RESULT: Slot = Slot::new("tool.result");
    /// Session sidebar sections (files, todos, context, bridges).
    /// Contributions stack top to bottom by `order`.
    pub const SESSION_SECTION: Slot = Slot::new("session.section");
    /// Settings dialog rows contributed by extensions.
    pub const SETTING_ROW: Slot = Slot::new("setting.row");

    /// Welcome-screen regions.
    pub const HOME_TIPS: Slot = Slot::new("home.tips");
    pub const HOME_FOOTER: Slot = Slot::new("home.footer");

    /// Transient status line.
    pub const NOTICE: Slot = Slot::new("notice");

    /// Optional session header. Empty content means zero height.
    pub const HEADER: Slot = Slot::new("header");
    /// Footer main row contributions (segmented status line).
    pub const FOOTER_MAIN: Slot = Slot::new("footer.main");
    /// Footer extension rows below the main status line.
    pub const FOOTER_EXTENSION: Slot = Slot::new("footer.extension");
}

/// Read-only context handed to slot content each frame. `data` carries the
/// per-frame payload a slot renders (session snapshot and the like), so slot
/// content stays `'static` while still reading live state.
pub struct SlotContext<'a, D> {
    pub theme: &'a Theme,
    pub width: u16,
    pub height: u16,
    pub data: &'a D,
}

impl<'a, D> SlotContext<'a, D> {
    pub fn new(theme: &'a Theme, width: u16, height: u16, data: &'a D) -> Self {
        Self {
            theme,
            width,
            height,
            data,
        }
    }
}

/// Content a plugin paints into a slot.
///
/// Mirrors [`crate::renderable::Renderable`] but carries theme and the
/// per-frame payload through [`SlotContext`], which the plain `Renderable`
/// contract does not. Returning `0` from [`SlotContent::desired_height`]
/// hides the content for that frame.
pub trait SlotContent<D>: Send + Sync {
    /// Rows this content needs at `width` for `data`.
    fn desired_height(&self, width: u16, data: &D) -> u16;

    /// Paint into `area`.
    fn render(&self, frame: &mut Frame, area: Rect, ctx: &SlotContext<'_, D>);

    /// Optionally react to an input event. The default is a no-op that
    /// passes the event through, so pure-render plugins need no change.
    /// `area` is the region this content occupies; `event` carries
    /// coordinates relative to it. Side effects go through `reply`, never
    /// by borrowing application state.
    fn handle_event(
        &self,
        _event: &SlotEvent,
        _area: Rect,
        _ctx: &SlotContext<'_, D>,
        _reply: &mut dyn FnMut(SlotReply),
    ) -> SlotEventOutcome {
        SlotEventOutcome::Passed
    }
}

/// Adapter turning a height callback and a render callback into
/// [`SlotContent`], for content that needs no dedicated type.
pub struct FnSlot<H, R> {
    height: H,
    render: R,
}

impl<H, R> FnSlot<H, R> {
    pub fn new(height: H, render: R) -> Self {
        Self { height, render }
    }
}

impl<D, H, R> SlotContent<D> for FnSlot<H, R>
where
    H: Fn(u16, &D) -> u16 + Send + Sync,
    R: Fn(&mut Frame, Rect, &SlotContext<'_, D>) + Send + Sync,
{
    fn desired_height(&self, width: u16, data: &D) -> u16 {
        (self.height)(width, data)
    }

    fn render(&self, frame: &mut Frame, area: Rect, ctx: &SlotContext<'_, D>) {
        (self.render)(frame, area, ctx)
    }
}

/// Adapter that adds optional event handling to a callback-based slot.
/// Useful for plugins that render interactive rows without a dedicated type.
pub struct FnEventSlot<H, R, E> {
    inner: FnSlot<H, R>,
    event: E,
}

impl<H, R, E> FnEventSlot<H, R, E> {
    pub fn new(height: H, render: R, event: E) -> Self {
        Self {
            inner: FnSlot::new(height, render),
            event,
        }
    }
}

impl<D, H, R, E> SlotContent<D> for FnEventSlot<H, R, E>
where
    H: Fn(u16, &D) -> u16 + Send + Sync,
    R: Fn(&mut Frame, Rect, &SlotContext<'_, D>) + Send + Sync,
    E: Fn(&SlotEvent, Rect, &SlotContext<'_, D>, &mut dyn FnMut(SlotReply)) -> SlotEventOutcome
        + Send
        + Sync,
{
    fn desired_height(&self, width: u16, data: &D) -> u16 {
        self.inner.desired_height(width, data)
    }

    fn render(&self, frame: &mut Frame, area: Rect, ctx: &SlotContext<'_, D>) {
        self.inner.render(frame, area, ctx)
    }

    fn handle_event(
        &self,
        event: &SlotEvent,
        area: Rect,
        ctx: &SlotContext<'_, D>,
        reply: &mut dyn FnMut(SlotReply),
    ) -> SlotEventOutcome {
        (self.event)(event, area, ctx, reply)
    }
}
