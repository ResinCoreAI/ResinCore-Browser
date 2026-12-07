//! Values shared by every interface. Geometry is 1/64 CSS px fixed point, like layout.

use crate::codec::BoundedString;

macro_rules! id_type {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
        pub struct $name(pub u32);
    )*};
}

id_type!(
    /// A navigation the browser approved; the renderer echoes it in `DidCommitNavigation`.
    NavId,
    /// A subresource or network request, unique per channel.
    ReqId,
    /// A response body stream, unique per channel.
    BodyId,
    /// A tile buffer granted to a renderer (index into the channel's tile table).
    TileId,
    /// A shared-memory region, as an index into the channel's handle table. The OS handle
    /// itself lives in `patina-platform`.
    ShmId,
    /// A renderer, as the browser numbers them.
    RendererId,
);

/// SHA-256 of the running executable (design §12.2). Both ends of a channel must match.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct BuildId(pub [u8; 32]);

/// 1/64 CSS px.
pub type Fixed = i32;

/// A point in 1/64 CSS px.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct IpcPoint {
    /// x, 1/64 px.
    pub x: Fixed,
    /// y, 1/64 px.
    pub y: Fixed,
}

/// A rectangle in 1/64 CSS px. Width and height are never negative in a valid message.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct IpcRect {
    /// Left, 1/64 px.
    pub x: Fixed,
    /// Top, 1/64 px.
    pub y: Fixed,
    /// Width, 1/64 px.
    pub width: Fixed,
    /// Height, 1/64 px.
    pub height: Fixed,
}

/// Modifier keys held during an event.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Modifiers(pub u8);

impl Modifiers {
    /// Shift.
    pub const SHIFT: u8 = 1;
    /// Control.
    pub const CTRL: u8 = 2;
    /// Alt / Option.
    pub const ALT: u8 = 4;
    /// Windows / Command.
    pub const META: u8 = 8;

    /// Whether every bit in `bits` is set.
    pub fn has(self, bits: u8) -> bool {
        self.0 & bits == bits
    }
}

/// A pointer button.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MouseButton {
    /// Primary (usually left).
    Primary,
    /// Middle / wheel.
    Middle,
    /// Secondary (usually right).
    Secondary,
    /// Back side button.
    Back,
    /// Forward side button.
    Forward,
}

/// Keys that are not text. A closed set: no raw OS key codes cross the boundary.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NamedKey {
    /// Enter / Return.
    Enter,
    /// Tab.
    Tab,
    /// Space bar (also sent as text when it types a space).
    Space,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Escape.
    Escape,
    /// Left arrow.
    ArrowLeft,
    /// Right arrow.
    ArrowRight,
    /// Up arrow.
    ArrowUp,
    /// Down arrow.
    ArrowDown,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Insert.
    Insert,
    /// Context menu key.
    ContextMenu,
    /// F1–F12 as 1–12.
    F(u8),
}

/// A logical key.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    /// A key that produces text, as that text (at most 16 bytes).
    Character(BoundedString<16>),
    /// A key that does not produce text.
    Named(NamedKey),
    /// A key this build does not map.
    Unidentified,
}

/// How a wheel delta is measured.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WheelMode {
    /// 1/64 CSS px.
    Pixel,
    /// Lines (×64).
    Line,
}

/// Input delivered to the content area (design §4.2). Positions are in the page's viewport
/// space, 1/64 CSS px.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum InputEvent {
    /// The pointer moved.
    PointerMove {
        /// Position.
        pos: IpcPoint,
        /// Buttons held, bit per [`MouseButton`] in declaration order.
        buttons: u8,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// A button went down.
    PointerDown {
        /// Position.
        pos: IpcPoint,
        /// Button.
        button: MouseButton,
        /// 1 = single, 2 = double, 3 = triple click (counted by the shell).
        click_count: u8,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// A button went up.
    PointerUp {
        /// Position.
        pos: IpcPoint,
        /// Button.
        button: MouseButton,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// Wheel or touchpad scroll.
    Wheel {
        /// Position.
        pos: IpcPoint,
        /// Horizontal delta.
        delta_x: i32,
        /// Vertical delta.
        delta_y: i32,
        /// Unit of the deltas.
        mode: WheelMode,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// A key went down.
    KeyDown {
        /// The key.
        key: Key,
        /// Auto-repeat.
        repeat: bool,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// A key went up.
    KeyUp {
        /// The key.
        key: Key,
        /// Modifiers held.
        mods: Modifiers,
    },
    /// Committed text from the keyboard layout (Thai arrives here, not through IME).
    Text(BoundedString<256>),
    /// The content area gained keyboard focus.
    FocusIn,
    /// The content area lost keyboard focus.
    FocusOut,
}

/// Mouse cursor shape the page asks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum CursorKind {
    /// Arrow.
    #[default]
    Default,
    /// Hand over a link.
    Pointer,
    /// I-beam over text.
    Text,
    /// Not allowed.
    NotAllowed,
    /// Busy.
    Progress,
}

/// Lifecycle state of a tab's page (design §16).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lifecycle {
    /// Visible and interactive.
    Active,
    /// Hidden: no raster, timers slowed.
    Background,
    /// Hidden and paused: caches dropped.
    Frozen,
}

/// Where a navigation the page asked for should open.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Disposition {
    /// Replace the current page.
    CurrentTab,
    /// Open in a new tab.
    NewTab,
    /// Save to disk.
    Download,
}

/// HTTP method of a page-initiated navigation (forms submit GET or POST in phase 3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NavMethod {
    /// GET.
    Get,
    /// POST with an `application/x-www-form-urlencoded` body.
    PostUrlEncoded,
}

/// What a subresource is for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResourceKind {
    /// `<link rel=stylesheet>` or `@import`.
    Stylesheet,
    /// `<img>`.
    Image,
    /// A web font.
    Font,
}

/// Editing commands the browser forwards to the page.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum EditCommand {
    /// Copy the selection (answered with `SelectionText`).
    Copy,
    /// Cut from the focused editable control.
    Cut,
    /// Select everything in the focused control or the page.
    SelectAll,
    /// Insert clipboard text the browser read.
    Paste(BoundedString<{ 1 << 20 }>),
    /// Undo in the focused control.
    Undo,
    /// Redo in the focused control.
    Redo,
}
