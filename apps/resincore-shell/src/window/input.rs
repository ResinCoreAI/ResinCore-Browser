//! winit input → [`ShellEvent`] (design §15, §9.3). Plain functions over the parts of winit
//! events that tests can build (keys, modifier state, IME events, sizes, scroll deltas), so
//! the translation is checked by tables without a window.
//!
//! Positions are window pixels as 1/64 px (`resincore_browser::UiInput`). The window lays out at
//! device pixels (CSS px = device px in phase 3), so a DPI change is a resize to the new
//! physical size.

use resincore_browser::{Command, ImeEvent, ShellEvent, Size};
use resincore_ipc::codec::BoundedString;
use resincore_ipc::types::{
    CursorKind, InputEvent, IpcPoint, Key, Modifiers, MouseButton, NamedKey, WheelMode,
};
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, Ime, MouseButton as WButton, MouseScrollDelta};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey as WNamed};
use winit::window::CursorIcon;

/// Lines one wheel notch scrolls (the common desktop default).
pub(crate) const LINES_PER_NOTCH: f64 = 3.0;
/// Most time between two presses of a double or triple click.
pub(crate) const MULTI_CLICK_MS: u64 = 500;
/// Farthest the pointer may move between the presses of a multi-click (px).
pub(crate) const MULTI_CLICK_SLOP: i32 = 4;
/// Longest preedit or commit text passed on (bytes; the browser cuts again for the contract).
pub(crate) const MAX_IME_BYTES: usize = 4096;

/// winit modifier state as the contract's bitset.
pub(crate) fn modifiers(m: ModifiersState) -> Modifiers {
    let mut bits = 0;
    if m.shift_key() {
        bits |= Modifiers::SHIFT;
    }
    if m.control_key() {
        bits |= Modifiers::CTRL;
    }
    if m.alt_key() {
        bits |= Modifiers::ALT;
    }
    if m.super_key() {
        bits |= Modifiers::META;
    }
    Modifiers(bits)
}

/// The contract's name for a winit named key (`None`: not passed on, e.g. a modifier alone).
fn named(k: WNamed) -> Option<NamedKey> {
    Some(match k {
        WNamed::Enter => NamedKey::Enter,
        WNamed::Tab => NamedKey::Tab,
        WNamed::Space => NamedKey::Space,
        WNamed::Backspace => NamedKey::Backspace,
        WNamed::Delete => NamedKey::Delete,
        WNamed::Escape => NamedKey::Escape,
        WNamed::ArrowLeft => NamedKey::ArrowLeft,
        WNamed::ArrowRight => NamedKey::ArrowRight,
        WNamed::ArrowUp => NamedKey::ArrowUp,
        WNamed::ArrowDown => NamedKey::ArrowDown,
        WNamed::Home => NamedKey::Home,
        WNamed::End => NamedKey::End,
        WNamed::PageUp => NamedKey::PageUp,
        WNamed::PageDown => NamedKey::PageDown,
        WNamed::Insert => NamedKey::Insert,
        WNamed::ContextMenu => NamedKey::ContextMenu,
        WNamed::F1 => NamedKey::F(1),
        WNamed::F2 => NamedKey::F(2),
        WNamed::F3 => NamedKey::F(3),
        WNamed::F4 => NamedKey::F(4),
        WNamed::F5 => NamedKey::F(5),
        WNamed::F6 => NamedKey::F(6),
        WNamed::F7 => NamedKey::F(7),
        WNamed::F8 => NamedKey::F(8),
        WNamed::F9 => NamedKey::F(9),
        WNamed::F10 => NamedKey::F(10),
        WNamed::F11 => NamedKey::F(11),
        WNamed::F12 => NamedKey::F(12),
        _ => return None,
    })
}

/// The contract's key for a winit logical key. winit's logical key ignores Ctrl, so Ctrl+T
/// arrives as `Character("t")` and the browser's shortcuts match it.
fn logical(key: &WKey) -> Option<Key> {
    match key {
        WKey::Named(n) => named(*n).map(Key::Named),
        WKey::Character(c) => Some(Key::Character(BoundedString::truncated(c.as_str()))),
        // A dead key is still composing; an unidentified key has nothing to say.
        WKey::Dead(_) | WKey::Unidentified(_) => None,
    }
}

/// Whether `text` from a key press is typed text: not a control character (Enter, Tab and
/// Backspace come as `\r`, `\t`, `\u{8}`), not a Ctrl or Cmd shortcut, and not Alt+key on
/// Windows and Linux (AltGr, reported as Ctrl+Alt on Windows, still types). On macOS Option
/// types characters.
fn typed(text: &str, mods: ModifiersState) -> bool {
    let ctrl = mods.control_key();
    let alt = mods.alt_key();
    let shortcut =
        mods.super_key() || (ctrl && !alt) || (alt && !ctrl && !cfg!(target_os = "macos"));
    !shortcut && !text.is_empty() && !text.chars().any(char::is_control)
}

/// A keyboard event: `KeyDown`/`KeyUp`, then `Text` for a press that types. The browser keys
/// (Back, Forward, Refresh) are commands.
pub(crate) fn key(
    key: &WKey,
    text: Option<&str>,
    state: ElementState,
    repeat: bool,
    mods: ModifiersState,
) -> Vec<ShellEvent> {
    let pressed = state == ElementState::Pressed;
    let command = match key {
        WKey::Named(WNamed::BrowserBack) => Some(Command::Back),
        WKey::Named(WNamed::BrowserForward) => Some(Command::Forward),
        WKey::Named(WNamed::BrowserRefresh) => Some(Command::Reload),
        _ => None,
    };
    if let Some(c) = command {
        return if pressed {
            vec![ShellEvent::Command(c)]
        } else {
            Vec::new()
        };
    }
    let m = modifiers(mods);
    let mut out = Vec::new();
    if let Some(k) = logical(key) {
        out.push(ShellEvent::Input(if pressed {
            InputEvent::KeyDown {
                key: k,
                repeat,
                mods: m,
            }
        } else {
            InputEvent::KeyUp { key: k, mods: m }
        }));
    }
    if pressed
        && let Some(t) = text
        && typed(t, mods)
    {
        out.push(ShellEvent::Input(InputEvent::Text(
            BoundedString::truncated(t),
        )));
    }
    out
}

/// `text` cut to at most `max` bytes on a character boundary.
fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

/// An IME event. `Enabled` says nothing yet; `Disabled` ends a composition (an empty preedit).
/// The preedit cursor is a byte range in the text.
pub(crate) fn ime(ime: &Ime) -> Option<ShellEvent> {
    let ev = match ime {
        Ime::Enabled => return None,
        Ime::Preedit(text, cursor) => {
            let text = cut(text, MAX_IME_BYTES);
            let len = text.len();
            let clamp = |i: usize| u32::try_from(i.min(len)).unwrap_or(u32::MAX);
            ImeEvent::Preedit {
                text: text.to_owned(),
                cursor: cursor.map(|(a, b)| (clamp(a), clamp(b))),
            }
        }
        Ime::Commit(text) => ImeEvent::Commit(cut(text, MAX_IME_BYTES).to_owned()),
        Ime::Disabled => ImeEvent::Preedit {
            text: String::new(),
            cursor: None,
        },
    };
    Some(ShellEvent::Ime(ev))
}

/// The window's inner size changed (also after a DPI change: phase 3 lays out at device px).
pub(crate) fn resize(size: PhysicalSize<u32>) -> ShellEvent {
    ShellEvent::Resize(Size::new(size.width, size.height))
}

/// The window gained or lost the keyboard.
pub(crate) fn focus(focused: bool) -> ShellEvent {
    ShellEvent::Input(if focused {
        InputEvent::FocusIn
    } else {
        InputEvent::FocusOut
    })
}

/// A wheel or touchpad scroll at `pos`. winit's deltas are positive when the content should
/// move right/down (scrolling up); the contract's are positive when scrolling down. A notch
/// (`LineDelta`) scrolls [`LINES_PER_NOTCH`] lines. Zero or non-finite deltas give nothing.
pub(crate) fn wheel(delta: MouseScrollDelta, pos: IpcPoint, mods: Modifiers) -> Option<ShellEvent> {
    let (dx, dy, mode) = match delta {
        MouseScrollDelta::LineDelta(x, y) => (
            -f64::from(x) * LINES_PER_NOTCH,
            -f64::from(y) * LINES_PER_NOTCH,
            WheelMode::Line,
        ),
        MouseScrollDelta::PixelDelta(p) => (-p.x, -p.y, WheelMode::Pixel),
    };
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    // Saturating float-to-int conversion: huge deltas cannot overflow.
    let (delta_x, delta_y) = ((dx * 64.0).round() as i32, (dy * 64.0).round() as i32);
    if delta_x == 0 && delta_y == 0 {
        return None;
    }
    Some(ShellEvent::Input(InputEvent::Wheel {
        pos,
        delta_x,
        delta_y,
        mode,
        mods,
    }))
}

/// A window position (physical px) as 1/64 px; NaN is 0, off-window values saturate.
pub(crate) fn point(x: f64, y: f64) -> IpcPoint {
    IpcPoint {
        x: (x * 64.0) as i32,
        y: (y * 64.0) as i32,
    }
}

/// The pointer state the window keeps between events: position, buttons held and the click
/// count (double and triple clicks are counted here, design §4.2).
#[derive(Debug, Default)]
pub(crate) struct Pointer {
    pos: IpcPoint,
    buttons: u8,
    last_press: Option<(MouseButton, IpcPoint, u64)>,
    clicks: u8,
}

/// Bit of a button in `PointerMove::buttons` (declaration order of `MouseButton`).
fn bit(b: MouseButton) -> u8 {
    match b {
        MouseButton::Primary => 1,
        MouseButton::Middle => 2,
        MouseButton::Secondary => 4,
        MouseButton::Back => 8,
        MouseButton::Forward => 16,
    }
}

impl Pointer {
    /// Where the pointer is (1/64 px).
    pub(crate) fn pos(&self) -> IpcPoint {
        self.pos
    }

    /// The pointer moved to (`x`, `y`) physical px.
    pub(crate) fn moved(&mut self, x: f64, y: f64, mods: Modifiers) -> ShellEvent {
        self.pos = point(x, y);
        ShellEvent::Input(InputEvent::PointerMove {
            pos: self.pos,
            buttons: self.buttons,
            mods,
        })
    }

    /// A button went down or up at `now_ms` (any monotonic milliseconds). The side buttons are
    /// Back and Forward commands; other buttons give nothing.
    pub(crate) fn button(
        &mut self,
        button: WButton,
        state: ElementState,
        mods: Modifiers,
        now_ms: u64,
    ) -> Option<ShellEvent> {
        let pressed = state == ElementState::Pressed;
        let b = match button {
            WButton::Left => MouseButton::Primary,
            WButton::Right => MouseButton::Secondary,
            WButton::Middle => MouseButton::Middle,
            WButton::Back => return pressed.then_some(ShellEvent::Command(Command::Back)),
            WButton::Forward => return pressed.then_some(ShellEvent::Command(Command::Forward)),
            WButton::Other(_) => return None,
        };
        let pos = self.pos;
        if !pressed {
            self.buttons &= !bit(b);
            return Some(ShellEvent::Input(InputEvent::PointerUp {
                pos,
                button: b,
                mods,
            }));
        }
        self.buttons |= bit(b);
        let near = |p: IpcPoint| {
            let slop = i64::from(MULTI_CLICK_SLOP) * 64;
            (i64::from(p.x) - i64::from(pos.x)).abs() <= slop
                && (i64::from(p.y) - i64::from(pos.y)).abs() <= slop
        };
        let again = self.last_press.is_some_and(|(lb, lp, lt)| {
            lb == b && near(lp) && now_ms.saturating_sub(lt) <= MULTI_CLICK_MS
        });
        // 1, 2, 3, then 1 again: a fourth click starts over.
        self.clicks = if again { self.clicks % 3 + 1 } else { 1 };
        self.last_press = Some((b, pos, now_ms));
        Some(ShellEvent::Input(InputEvent::PointerDown {
            pos,
            button: b,
            click_count: self.clicks,
            mods,
        }))
    }
}

/// The window cursor for the cursor a page asks for.
pub(crate) fn cursor_icon(c: CursorKind) -> CursorIcon {
    match c {
        CursorKind::Default => CursorIcon::Default,
        CursorKind::Pointer => CursorIcon::Pointer,
        CursorKind::Text => CursorIcon::Text,
        CursorKind::NotAllowed => CursorIcon::NotAllowed,
        CursorKind::Progress => CursorIcon::Progress,
    }
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalPosition;
    use winit::keyboard::{NativeKey, SmolStr};

    use super::*;

    const NONE: ModifiersState = ModifiersState::empty();
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;
    const ALT: ModifiersState = ModifiersState::ALT;
    const SUPER: ModifiersState = ModifiersState::SUPER;
    const DOWN: ElementState = ElementState::Pressed;
    const UP: ElementState = ElementState::Released;

    fn ch(s: &str) -> WKey {
        WKey::Character(SmolStr::new(s))
    }

    fn down(k: Key, mods: u8) -> ShellEvent {
        ShellEvent::Input(InputEvent::KeyDown {
            key: k,
            repeat: false,
            mods: Modifiers(mods),
        })
    }

    fn text(s: &str) -> ShellEvent {
        ShellEvent::Input(InputEvent::Text(BoundedString::truncated(s)))
    }

    fn c(s: &str) -> Key {
        Key::Character(BoundedString::truncated(s))
    }

    #[test]
    fn modifier_bits() {
        assert_eq!(modifiers(NONE), Modifiers(0));
        assert_eq!(
            modifiers(SHIFT | CTRL | ALT | SUPER),
            Modifiers(Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META)
        );
        assert_eq!(modifiers(ALT), Modifiers(Modifiers::ALT));
    }

    /// Key presses: (key, text, modifiers) → events, in order.
    #[test]
    fn key_table() {
        let alt_types = cfg!(target_os = "macos");
        let mut table: Vec<(WKey, Option<&str>, ModifiersState, Vec<ShellEvent>)> = vec![
            // A letter: KeyDown with the character, then the text it types.
            (ch("a"), Some("a"), NONE, vec![down(c("a"), 0), text("a")]),
            (
                ch("A"),
                Some("A"),
                SHIFT,
                vec![down(c("A"), Modifiers::SHIFT), text("A")],
            ),
            // Thai comes from the keyboard layout as text (design §9.3).
            (ch("ก"), Some("ก"), NONE, vec![down(c("ก"), 0), text("ก")]),
            // Shortcuts: the key with Ctrl / Cmd, no text (Ctrl+A types U+0001 on Windows).
            (
                ch("t"),
                Some("\u{14}"),
                CTRL,
                vec![down(c("t"), Modifiers::CTRL)],
            ),
            (
                ch("c"),
                Some("c"),
                SUPER,
                vec![down(c("c"), Modifiers::META)],
            ),
            (
                ch("l"),
                None,
                CTRL | SHIFT,
                vec![down(c("l"), Modifiers::CTRL | Modifiers::SHIFT)],
            ),
            // AltGr (Ctrl+Alt on Windows) still types.
            (
                ch("@"),
                Some("@"),
                CTRL | ALT,
                vec![down(c("@"), Modifiers::CTRL | Modifiers::ALT), text("@")],
            ),
            // Named keys: control characters are not text.
            (
                WKey::Named(WNamed::Enter),
                Some("\r"),
                NONE,
                vec![down(Key::Named(NamedKey::Enter), 0)],
            ),
            (
                WKey::Named(WNamed::Tab),
                Some("\t"),
                SHIFT,
                vec![down(Key::Named(NamedKey::Tab), Modifiers::SHIFT)],
            ),
            (
                WKey::Named(WNamed::Backspace),
                Some("\u{8}"),
                NONE,
                vec![down(Key::Named(NamedKey::Backspace), 0)],
            ),
            (
                WKey::Named(WNamed::Space),
                Some(" "),
                NONE,
                vec![down(Key::Named(NamedKey::Space), 0), text(" ")],
            ),
            (
                WKey::Named(WNamed::F5),
                None,
                NONE,
                vec![down(Key::Named(NamedKey::F(5)), 0)],
            ),
            (
                WKey::Named(WNamed::F12),
                None,
                NONE,
                vec![down(Key::Named(NamedKey::F(12)), 0)],
            ),
            (
                WKey::Named(WNamed::ArrowLeft),
                None,
                ALT,
                vec![down(Key::Named(NamedKey::ArrowLeft), Modifiers::ALT)],
            ),
            (
                WKey::Named(WNamed::PageDown),
                None,
                CTRL,
                vec![down(Key::Named(NamedKey::PageDown), Modifiers::CTRL)],
            ),
            (
                WKey::Named(WNamed::Escape),
                Some("\u{1b}"),
                NONE,
                vec![down(Key::Named(NamedKey::Escape), 0)],
            ),
            // Browser keys are commands.
            (
                WKey::Named(WNamed::BrowserBack),
                None,
                NONE,
                vec![ShellEvent::Command(Command::Back)],
            ),
            (
                WKey::Named(WNamed::BrowserForward),
                None,
                NONE,
                vec![ShellEvent::Command(Command::Forward)],
            ),
            (
                WKey::Named(WNamed::BrowserRefresh),
                None,
                NONE,
                vec![ShellEvent::Command(Command::Reload)],
            ),
            // Modifiers alone, dead keys and unknown keys give nothing.
            (WKey::Named(WNamed::Shift), None, SHIFT, vec![]),
            (WKey::Named(WNamed::Control), None, CTRL, vec![]),
            (WKey::Dead(Some('´')), None, NONE, vec![]),
            (
                WKey::Unidentified(NativeKey::Unidentified),
                None,
                NONE,
                vec![],
            ),
            // A key the contract does not name can still type (some layouts).
            (
                WKey::Unidentified(NativeKey::Unidentified),
                Some("é"),
                NONE,
                vec![text("é")],
            ),
            // Long characters are cut to the contract's 16 bytes.
            (ch("ก่ก่ก่ก่ก่ก่"), None, NONE, vec![down(c("ก่ก่ก่ก่ก่ก่"), 0)]),
        ];
        // Alt+D focuses the address bar; it types only on macOS (Option composes).
        table.push((
            ch("d"),
            Some("d"),
            ALT,
            if alt_types {
                vec![down(c("d"), Modifiers::ALT), text("d")]
            } else {
                vec![down(c("d"), Modifiers::ALT)]
            },
        ));
        for (k, t, mods, want) in table {
            assert_eq!(key(&k, t, DOWN, false, mods), want, "{k:?} {t:?} {mods:?}");
        }
    }

    #[test]
    fn key_release_and_repeat() {
        assert_eq!(
            key(&ch("a"), Some("a"), UP, false, CTRL),
            vec![ShellEvent::Input(InputEvent::KeyUp {
                key: c("a"),
                mods: Modifiers(Modifiers::CTRL)
            })]
        );
        assert_eq!(
            key(&WKey::Named(WNamed::BrowserBack), None, UP, false, NONE),
            vec![]
        );
        assert_eq!(
            key(&WKey::Named(WNamed::ArrowDown), None, DOWN, true, NONE),
            vec![ShellEvent::Input(InputEvent::KeyDown {
                key: Key::Named(NamedKey::ArrowDown),
                repeat: true,
                mods: Modifiers(0)
            })]
        );
        assert_eq!(key(&ch("x"), Some("x"), UP, false, NONE).len(), 1);
    }

    /// IME: (winit event) → event (design §9.3).
    #[test]
    fn ime_table() {
        let preedit = |t: &str, cursor| {
            Some(ShellEvent::Ime(ImeEvent::Preedit {
                text: t.into(),
                cursor,
            }))
        };
        let long = "あ".repeat(2000);
        let cut_long = "あ".repeat(MAX_IME_BYTES / 3);
        for (event, want) in [
            (Ime::Enabled, None),
            (
                Ime::Preedit("にほん".into(), Some((3, 6))),
                preedit("にほん", Some((3, 6))),
            ),
            (Ime::Preedit("か".into(), None), preedit("か", None)),
            (
                Ime::Preedit("か".into(), Some((0, 99))),
                preedit("か", Some((0, 3))),
            ),
            (Ime::Preedit(String::new(), None), preedit("", None)),
            (
                Ime::Commit("日本".into()),
                Some(ShellEvent::Ime(ImeEvent::Commit("日本".into()))),
            ),
            (Ime::Disabled, preedit("", None)),
            (
                Ime::Commit(long.clone()),
                Some(ShellEvent::Ime(ImeEvent::Commit(cut_long.clone()))),
            ),
            (
                Ime::Preedit(long.clone(), Some((6000, 6000))),
                preedit(&cut_long, Some((4095, 4095))),
            ),
        ] {
            assert_eq!(ime(&event), want, "{event:?}");
        }
    }

    /// Size, DPI and focus.
    #[test]
    fn window_table() {
        for (size, want) in [
            ((1280, 800), Size::new(1280, 800)),
            // A DPI change to 200% arrives as the new physical size.
            ((2560, 1600), Size::new(2560, 1600)),
            // Minimised: the browser clamps to 1 × 1 itself.
            ((0, 0), Size::new(0, 0)),
        ] {
            assert_eq!(
                resize(PhysicalSize::new(size.0, size.1)),
                ShellEvent::Resize(want)
            );
        }
        assert_eq!(focus(true), ShellEvent::Input(InputEvent::FocusIn));
        assert_eq!(focus(false), ShellEvent::Input(InputEvent::FocusOut));
    }

    /// Wheel: (delta) → (dx, dy, mode) in 1/64 units, positive = down/right.
    #[test]
    fn wheel_table() {
        let pos = point(10.0, 200.0);
        let mods = Modifiers(Modifiers::SHIFT);
        for (delta, want) in [
            (
                MouseScrollDelta::LineDelta(0.0, -1.0),
                Some((0, 3 * 64, WheelMode::Line)),
            ),
            (
                MouseScrollDelta::LineDelta(0.0, 2.0),
                Some((0, -6 * 64, WheelMode::Line)),
            ),
            (
                MouseScrollDelta::LineDelta(0.5, 0.0),
                Some((-96, 0, WheelMode::Line)),
            ),
            (
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -12.5)),
                Some((0, 800, WheelMode::Pixel)),
            ),
            (
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -1e300)),
                Some((0, i32::MAX, WheelMode::Pixel)),
            ),
            (MouseScrollDelta::LineDelta(0.0, 0.0), None),
            (MouseScrollDelta::LineDelta(f32::NAN, 1.0), None),
            (
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(f64::INFINITY, 0.0)),
                None,
            ),
        ] {
            let got = wheel(delta, pos, mods);
            let want = want.map(|(delta_x, delta_y, mode)| {
                ShellEvent::Input(InputEvent::Wheel {
                    pos,
                    delta_x,
                    delta_y,
                    mode,
                    mods,
                })
            });
            assert_eq!(got, want, "{delta:?}");
        }
    }

    /// Mouse: moves carry the buttons held; presses count double and triple clicks.
    #[test]
    fn pointer_table() {
        let none = Modifiers(0);
        let mut p = Pointer::default();
        assert_eq!(
            p.moved(10.5, 20.25, none),
            ShellEvent::Input(InputEvent::PointerMove {
                pos: IpcPoint { x: 672, y: 1296 },
                buttons: 0,
                mods: none
            })
        );
        let press = |p: &mut Pointer, b, t| p.button(b, DOWN, none, t);
        let count = |e: Option<ShellEvent>| match e {
            Some(ShellEvent::Input(InputEvent::PointerDown { click_count, .. })) => click_count,
            other => panic!("not a press: {other:?}"),
        };
        assert_eq!(count(press(&mut p, WButton::Left, 1000)), 1);
        assert_eq!(
            p.moved(12.0, 22.0, none),
            ShellEvent::Input(InputEvent::PointerMove {
                pos: point(12.0, 22.0),
                buttons: 1,
                mods: none
            })
        );
        assert_eq!(
            p.button(WButton::Left, UP, none, 1050),
            Some(ShellEvent::Input(InputEvent::PointerUp {
                pos: point(12.0, 22.0),
                button: MouseButton::Primary,
                mods: none
            }))
        );
        assert_eq!(count(press(&mut p, WButton::Left, 1200)), 2);
        assert_eq!(count(press(&mut p, WButton::Left, 1400)), 3);
        assert_eq!(
            count(press(&mut p, WButton::Left, 1600)),
            1,
            "a fourth starts over"
        );
        assert_eq!(count(press(&mut p, WButton::Left, 2200)), 1, "too slow");
        let _ = p.moved(40.0, 22.0, none);
        assert_eq!(count(press(&mut p, WButton::Left, 2300)), 1, "too far");
        assert_eq!(
            count(press(&mut p, WButton::Right, 2400)),
            1,
            "other button"
        );
        assert_eq!(
            p.moved(40.0, 22.0, none),
            ShellEvent::Input(InputEvent::PointerMove {
                pos: point(40.0, 22.0),
                buttons: 1 | 4,
                mods: none
            })
        );
        assert_eq!(
            press(&mut p, WButton::Middle, 2500),
            Some(ShellEvent::Input(InputEvent::PointerDown {
                pos: point(40.0, 22.0),
                button: MouseButton::Middle,
                click_count: 1,
                mods: none
            }))
        );
        // Side buttons are history commands; unknown buttons give nothing.
        assert_eq!(
            press(&mut p, WButton::Back, 0),
            Some(ShellEvent::Command(Command::Back))
        );
        assert_eq!(
            press(&mut p, WButton::Forward, 0),
            Some(ShellEvent::Command(Command::Forward))
        );
        assert_eq!(p.button(WButton::Back, UP, none, 0), None);
        assert_eq!(press(&mut p, WButton::Other(7), 0), None);
        // Positions off the window saturate; NaN is 0.
        assert_eq!(point(-1e12, f64::NAN), IpcPoint { x: i32::MIN, y: 0 });
        assert_eq!(p.pos(), point(40.0, 22.0));
    }

    #[test]
    fn cursors() {
        for (kind, icon) in [
            (CursorKind::Default, CursorIcon::Default),
            (CursorKind::Pointer, CursorIcon::Pointer),
            (CursorKind::Text, CursorIcon::Text),
            (CursorKind::NotAllowed, CursorIcon::NotAllowed),
            (CursorKind::Progress, CursorIcon::Progress),
        ] {
            assert_eq!(cursor_icon(kind), icon);
        }
    }
}
