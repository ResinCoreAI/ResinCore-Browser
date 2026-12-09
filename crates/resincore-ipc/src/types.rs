//! Values shared by every interface. Geometry is 1/64 CSS px fixed point, like layout.

use crate::codec::{BoundedString, Decode, DecodeError, Encode, Reader, wire_enum, wire_struct};

macro_rules! id_type {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
        pub struct $name(pub u32);

        impl Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                self.0.encode(out);
            }
        }

        impl Decode for $name {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Ok(Self(u32::decode(r)?))
            }
        }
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
    /// itself lives in `resincore-platform`.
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
    /// A classic `<script src>` (phase-4 design §11).
    Script,
    /// A module script or one it imports (phase-4 design §11): a CORS request whose response
    /// must have a JavaScript MIME type.
    ModuleScript,
    /// A platform fallback font: the URL is a `resincore-font:` request naming characters
    /// no face of the page maps (`resincore_text::font::fallback`). The browser answers it
    /// from the OS font directories, never from the network.
    SystemFont,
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

// ---- Wire form (design §12.1). Nested enums carry a `u8` tag. ----

impl Encode for BuildId {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0);
    }
}

impl Decode for BuildId {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(r.take_array()?))
    }
}

wire_struct!(IpcPoint { x, y });

impl Encode for IpcRect {
    fn encode(&self, out: &mut Vec<u8>) {
        self.x.encode(out);
        self.y.encode(out);
        self.width.encode(out);
        self.height.encode(out);
    }
}

impl Decode for IpcRect {
    /// A negative width or height is [`DecodeError::BadValue`].
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let rect = IpcRect {
            x: Fixed::decode(r)?,
            y: Fixed::decode(r)?,
            width: Fixed::decode(r)?,
            height: Fixed::decode(r)?,
        };
        if rect.width < 0 || rect.height < 0 {
            return Err(DecodeError::BadValue);
        }
        Ok(rect)
    }
}

impl Modifiers {
    /// Every defined modifier bit.
    pub const ALL: u8 = Self::SHIFT | Self::CTRL | Self::ALT | Self::META;
}

impl Encode for Modifiers {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }
}

impl Decode for Modifiers {
    /// Bits outside [`Modifiers::ALL`] are [`DecodeError::BadValue`].
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bits = u8::decode(r)?;
        if bits & !Self::ALL != 0 {
            return Err(DecodeError::BadValue);
        }
        Ok(Self(bits))
    }
}

wire_enum!(MouseButton: u8 {
    0 => Primary,
    1 => Middle,
    2 => Secondary,
    3 => Back,
    4 => Forward,
});

impl NamedKey {
    /// Highest function key number carried by [`NamedKey::F`].
    pub const MAX_F: u8 = 12;
}

wire_enum!(@fields_only NamedKey: u8 {
    0 => Enter,
    1 => Tab,
    2 => Space,
    3 => Backspace,
    4 => Delete,
    5 => Escape,
    6 => ArrowLeft,
    7 => ArrowRight,
    8 => ArrowUp,
    9 => ArrowDown,
    10 => Home,
    11 => End,
    12 => PageUp,
    13 => PageDown,
    14 => Insert,
    15 => ContextMenu,
    16 => F(n),
});

impl Encode for NamedKey {
    fn encode(&self, out: &mut Vec<u8>) {
        self.wire_tag().encode(out);
        self.encode_fields(out);
    }
}

impl Decode for NamedKey {
    /// A function key outside 1–[`NamedKey::MAX_F`] is [`DecodeError::BadValue`].
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let key = Self::decode_fields(u8::decode(r)?, r)?;
        if let NamedKey::F(n) = key
            && !(1..=Self::MAX_F).contains(&n)
        {
            return Err(DecodeError::BadValue);
        }
        Ok(key)
    }
}

wire_enum!(Key: u8 {
    0 => Character(s),
    1 => Named(k),
    2 => Unidentified,
});

wire_enum!(WheelMode: u8 {
    0 => Pixel,
    1 => Line,
});

wire_enum!(InputEvent: u8 {
    0 => PointerMove { pos, buttons, mods },
    1 => PointerDown { pos, button, click_count, mods },
    2 => PointerUp { pos, button, mods },
    3 => Wheel { pos, delta_x, delta_y, mode, mods },
    4 => KeyDown { key, repeat, mods },
    5 => KeyUp { key, mods },
    6 => Text(s),
    7 => FocusIn,
    8 => FocusOut,
});

wire_enum!(CursorKind: u8 {
    0 => Default,
    1 => Pointer,
    2 => Text,
    3 => NotAllowed,
    4 => Progress,
});

wire_enum!(Lifecycle: u8 {
    0 => Active,
    1 => Background,
    2 => Frozen,
});

wire_enum!(Disposition: u8 {
    0 => CurrentTab,
    1 => NewTab,
    2 => Download,
});

wire_enum!(NavMethod: u8 {
    0 => Get,
    1 => PostUrlEncoded,
});

wire_enum!(ResourceKind: u8 {
    0 => Stylesheet,
    1 => Image,
    2 => Font,
    3 => Script,
    4 => ModuleScript,
    5 => SystemFont,
});

wire_enum!(EditCommand: u8 {
    0 => Copy,
    1 => Cut,
    2 => SelectAll,
    3 => Paste(s),
    4 => Undo,
    5 => Redo,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{decode_exact, encode_to_vec};

    #[test]
    fn scalar_types_round_trip() {
        let v = IpcRect {
            x: -64,
            y: 3,
            width: 0,
            height: i32::MAX,
        };
        assert_eq!(decode_exact::<IpcRect>(&encode_to_vec(&v)), Ok(v));
        let b = BuildId([7; 32]);
        assert_eq!(decode_exact::<BuildId>(&encode_to_vec(&b)), Ok(b));
        let m = Modifiers(Modifiers::ALL);
        assert_eq!(decode_exact::<Modifiers>(&encode_to_vec(&m)), Ok(m));
        for n in 1..=NamedKey::MAX_F {
            let k = NamedKey::F(n);
            assert_eq!(decode_exact::<NamedKey>(&encode_to_vec(&k)), Ok(k));
        }
    }

    #[test]
    fn invalid_values_are_rejected() {
        let neg = IpcRect {
            width: -1,
            ..IpcRect::default()
        };
        assert_eq!(
            decode_exact::<IpcRect>(&encode_to_vec(&neg)),
            Err(DecodeError::BadValue)
        );
        assert_eq!(
            decode_exact::<Modifiers>(&[0x10]),
            Err(DecodeError::BadValue)
        );
        assert_eq!(
            decode_exact::<NamedKey>(&[16, 0]),
            Err(DecodeError::BadValue)
        );
        assert_eq!(
            decode_exact::<NamedKey>(&[16, 13]),
            Err(DecodeError::BadValue)
        );
        assert_eq!(
            decode_exact::<NamedKey>(&[17]),
            Err(DecodeError::BadTag(17))
        );
        assert_eq!(
            decode_exact::<MouseButton>(&[5]),
            Err(DecodeError::BadTag(5))
        );
        assert_eq!(
            decode_exact::<InputEvent>(&[9]),
            Err(DecodeError::BadTag(9))
        );
    }
}
