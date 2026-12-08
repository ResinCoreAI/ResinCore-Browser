//! Scripted input (WP-W2): the DOM UI events a page sees for the browser's input (UI Events,
//! Pointer Events, HTML "fire a click", `input`/`change`). Each event fires before the
//! renderer's own default action; a listener that cancels a cancelable event skips that
//! action. After it, what the user changed in a control is pushed into the realm and
//! announced with `input` and `change`, and a focus move fires the focus events.

use resincore_common::atoms;
use resincore_dom::{Document, NodeId, NodeKind};
use resincore_ipc::renderer::FromRenderer;
use resincore_ipc::types::{InputEvent, IpcPoint, Key, MouseButton, NamedKey, WheelMode};
use resincore_webapi::{Modifiers, UiEvent};

use super::RendererHost;

/// CSS px are 64 units of an [`IpcPoint`].
const PX: f64 = 64.0;

/// What scripted input remembers between events of one page.
#[derive(Debug, Default)]
pub(super) struct DomInput {
    /// The element under the pointer (for `mouseover`/`mouseout`).
    hover: Option<NodeId>,
    /// The primary press: the element under it and its click count.
    press: Option<(Option<NodeId>, u8)>,
    /// The focused control and its value when it got focus (for `change` on blur).
    focus: Option<(NodeId, Option<String>)>,
}

/// The focused control's value (and every checkable's state) before an input.
#[derive(Debug, Default)]
pub(super) struct Snapshot {
    value: Option<(NodeId, String)>,
    checks: Vec<(NodeId, bool, bool)>,
}

fn mods_of(m: resincore_ipc::types::Modifiers) -> Modifiers {
    use resincore_ipc::types::Modifiers as M;
    Modifiers {
        ctrl: m.has(M::CTRL),
        shift: m.has(M::SHIFT),
        alt: m.has(M::ALT),
        meta: m.has(M::META),
    }
}

/// `MouseEvent.button` of `b`.
fn button(b: MouseButton) -> i32 {
    match b {
        MouseButton::Primary => 0,
        MouseButton::Middle => 1,
        MouseButton::Secondary => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

/// `MouseEvent.buttons` of the IPC bits (primary, middle, secondary, back, forward): the DOM
/// orders secondary before middle.
fn dom_buttons(b: u8) -> u16 {
    let b = u16::from(b);
    (b & 1) | ((b >> 2) & 1) << 1 | ((b >> 1) & 1) << 2 | (b & !7)
}

/// The DOM bit of button `b`.
fn button_bit(b: MouseButton) -> u16 {
    match b {
        MouseButton::Primary => 1,
        MouseButton::Secondary => 2,
        MouseButton::Middle => 4,
        MouseButton::Back => 8,
        MouseButton::Forward => 16,
    }
}

fn client(p: IpcPoint) -> (f64, f64) {
    (f64::from(p.x) / PX, f64::from(p.y) / PX)
}

/// `key`, `code`, legacy `keyCode` and `location` of `key` (UI Events KeyboardEvent key and
/// code values; a layout-independent guess for `code`).
fn key_info(key: &Key) -> (String, String, u32, u32) {
    match key {
        Key::Character(s) => {
            let s = s.as_str();
            let mut chars = s.chars();
            let (code, kc) = match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    let u = c.to_ascii_uppercase();
                    (format!("Key{u}"), u32::from(u))
                }
                (Some(c), None) if c.is_ascii_digit() => (format!("Digit{c}"), u32::from(c)),
                (Some(' '), None) => ("Space".to_owned(), 32),
                _ => (String::new(), 0),
            };
            (s.to_owned(), code, kc, 0)
        }
        Key::Named(n) => {
            let (k, kc): (&str, u32) = match n {
                NamedKey::Enter => ("Enter", 13),
                NamedKey::Tab => ("Tab", 9),
                NamedKey::Space => (" ", 32),
                NamedKey::Backspace => ("Backspace", 8),
                NamedKey::Delete => ("Delete", 46),
                NamedKey::Escape => ("Escape", 27),
                NamedKey::ArrowLeft => ("ArrowLeft", 37),
                NamedKey::ArrowUp => ("ArrowUp", 38),
                NamedKey::ArrowRight => ("ArrowRight", 39),
                NamedKey::ArrowDown => ("ArrowDown", 40),
                NamedKey::Home => ("Home", 36),
                NamedKey::End => ("End", 35),
                NamedKey::PageUp => ("PageUp", 33),
                NamedKey::PageDown => ("PageDown", 34),
                NamedKey::Insert => ("Insert", 45),
                NamedKey::ContextMenu => ("ContextMenu", 93),
                NamedKey::F(i) => {
                    let name = format!("F{i}");
                    return (name.clone(), name, 111 + u32::from(*i), 0);
                }
            };
            let code = if matches!(n, NamedKey::Space) {
                "Space"
            } else {
                k
            };
            (k.to_owned(), code.to_owned(), kc, 0)
        }
        Key::Unidentified => ("Unidentified".to_owned(), String::new(), 0, 0),
    }
}

/// The nearest common inclusive ancestor of `a` and `b` (bounded by the tree depth).
fn common_ancestor(doc: &Document, a: NodeId, b: NodeId) -> Option<NodeId> {
    let mut chain = Vec::new();
    let mut n = doc.get(a);
    while let Some(x) = n {
        chain.push(x.id());
        n = x.parent();
    }
    let mut n = doc.get(b);
    while let Some(x) = n {
        if chain.contains(&x.id()) {
            return Some(x.id());
        }
        n = x.parent();
    }
    None
}

fn mouse<'a>(
    type_: &'a str,
    (x, y): (f64, f64),
    button: i32,
    buttons: u16,
    mods: Modifiers,
    detail: i32,
    related: Option<NodeId>,
) -> UiEvent<'a> {
    UiEvent::Mouse {
        type_,
        x,
        y,
        button,
        buttons,
        mods,
        detail,
        related,
    }
}

impl RendererHost {
    /// Input from the browser: DOM events first when the page runs script, then the default
    /// action unless a listener canceled it.
    pub(super) fn input(&mut self, event: &InputEvent, out: &mut Vec<FromRenderer>) {
        let scripted = self.page.is_some() && self.js.as_ref().is_some_and(|s| s.js.has_realm());
        if !scripted {
            self.input_default(event, out);
            return;
        }
        let pointer_up = matches!(event, InputEvent::PointerUp { .. });
        let before = self.control_snapshot(pointer_up);
        let (run, kind, data): (bool, &str, Option<String>) = match event {
            InputEvent::PointerMove { pos, buttons, mods } => {
                self.pointer_move(*pos, *buttons, mods_of(*mods), out);
                (true, "", None)
            }
            InputEvent::PointerDown {
                pos,
                button: b,
                click_count,
                mods,
            } => {
                let t = self.target_at(*pos);
                let m = mods_of(*mods);
                let at = client(*pos);
                let bits = button_bit(*b);
                let detail = i32::from(*click_count);
                if let Some(t) = t {
                    let bt = button(*b);
                    self.fire(t, &mouse("pointerdown", at, bt, bits, m, 0, None), out);
                    self.fire(t, &mouse("mousedown", at, bt, bits, m, detail, None), out);
                }
                if *b == MouseButton::Primary {
                    self.dom.press = Some((t, *click_count));
                }
                (true, "", None)
            }
            InputEvent::PointerUp {
                pos,
                button: b,
                mods,
            } => (self.pointer_up(*pos, *b, mods_of(*mods), out), "", None),
            InputEvent::Wheel {
                pos,
                delta_x,
                delta_y,
                mode,
                mods,
            } => {
                let ok = match self.target_at(*pos) {
                    Some(t) => {
                        let (x, y) = client(*pos);
                        let (dx, dy, dm) = match mode {
                            WheelMode::Pixel => {
                                (f64::from(*delta_x) / PX, f64::from(*delta_y) / PX, 0)
                            }
                            WheelMode::Line => (f64::from(*delta_x), f64::from(*delta_y), 1),
                        };
                        let ev = UiEvent::Wheel {
                            x,
                            y,
                            delta_x: dx,
                            delta_y: dy,
                            delta_mode: dm,
                            mods: mods_of(*mods),
                        };
                        self.fire(t, &ev, out)
                    }
                    None => true,
                };
                (ok, "", None)
            }
            InputEvent::KeyDown { key, repeat, mods } => {
                let ok = self.key_event("keydown", key, *repeat, mods_of(*mods), out);
                let kind = match key {
                    Key::Named(NamedKey::Backspace) => "deleteContentBackward",
                    Key::Named(NamedKey::Delete) => "deleteContentForward",
                    Key::Named(NamedKey::Enter) => "insertLineBreak",
                    _ => "insertText",
                };
                (ok, kind, None)
            }
            InputEvent::KeyUp { key, mods } => {
                self.key_event("keyup", key, false, mods_of(*mods), out);
                (true, "", None)
            }
            InputEvent::Text(t) => {
                let text = t.as_str();
                (
                    self.text_events(text, out),
                    "insertText",
                    Some(text.to_owned()),
                )
            }
            _ => (true, "", None),
        };
        if run {
            self.input_default(event, out);
        }
        let kind = if kind.is_empty() { "insertText" } else { kind };
        self.after_input(before, kind, data.as_deref(), out);
    }

    /// Fire `ev` at `node` of the committed page; `false` if a listener canceled it.
    fn fire(&mut self, node: NodeId, ev: &UiEvent<'_>, out: &mut Vec<FromRenderer>) -> bool {
        let mut ok = true;
        self.on_page(out, |s, d| ok = s.js.fire_ui_event(d, node, ev));
        ok
    }

    /// Tell the realm the user's state of control `node`.
    fn sync_control(&mut self, node: NodeId, value: Option<&str>, checked: Option<bool>) {
        if let (Some(s), Some(p)) = (self.js.as_mut(), self.page.as_mut()) {
            s.js.set_control(&mut p.doc, node, value, checked);
        }
    }

    /// Whether `node` is still in the committed page's document.
    fn alive(&self, node: NodeId) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| p.doc.get(node).is_some())
    }

    /// The element under viewport point `pos`.
    fn target_at(&mut self, pos: IpcPoint) -> Option<NodeId> {
        let p = self.page.as_mut()?;
        let scroll = p.root_scroll();
        p.element_at(pos.x, pos.y, scroll)
    }

    /// The target of key events: the focused element, else the body (else the root).
    fn key_target(&self) -> Option<NodeId> {
        let p = self.page.as_ref()?;
        if let Some(f) = p.focused().filter(|&f| p.doc.get(f).is_some()) {
            return Some(f);
        }
        let root = p.doc.document_element()?;
        Some(
            root.children()
                .find(|c| c.kind() == NodeKind::Element && c.is_html(atoms::BODY))
                .unwrap_or(root)
                .id(),
        )
    }

    fn pointer_move(
        &mut self,
        pos: IpcPoint,
        buttons: u8,
        m: Modifiers,
        out: &mut Vec<FromRenderer>,
    ) {
        let t = self.target_at(pos);
        let at = client(pos);
        let b = dom_buttons(buttons);
        if t != self.dom.hover {
            let old = self.dom.hover.filter(|&o| self.alive(o));
            self.dom.hover = t;
            if let Some(o) = old {
                self.fire(o, &mouse("pointerout", at, 0, b, m, 0, t), out);
                self.fire(o, &mouse("mouseout", at, 0, b, m, 0, t), out);
            }
            if let Some(n) = t {
                self.fire(n, &mouse("pointerover", at, 0, b, m, 0, old), out);
                self.fire(n, &mouse("mouseover", at, 0, b, m, 0, old), out);
            }
        }
        if let Some(n) = t {
            self.fire(n, &mouse("pointermove", at, -1, b, m, 0, None), out);
            self.fire(n, &mouse("mousemove", at, 0, b, m, 0, None), out);
        }
    }

    /// `pointerup`, `mouseup`, then `click` at the common ancestor of the press and
    /// release targets. Returns whether the default action runs.
    fn pointer_up(
        &mut self,
        pos: IpcPoint,
        b: MouseButton,
        m: Modifiers,
        out: &mut Vec<FromRenderer>,
    ) -> bool {
        let t = self.target_at(pos);
        let at = client(pos);
        let bt = button(b);
        if let Some(t) = t {
            self.fire(t, &mouse("pointerup", at, bt, 0, m, 0, None), out);
            self.fire(t, &mouse("mouseup", at, bt, 0, m, 1, None), out);
        }
        if b != MouseButton::Primary {
            return true;
        }
        let Some((Some(down), clicks)) = self.dom.press.take() else {
            return true;
        };
        let target = match (t, self.page.as_ref()) {
            (Some(t), Some(p)) => common_ancestor(&p.doc, down, t),
            _ => None,
        };
        let Some(ct) = target else {
            return true;
        };
        // HTML "legacy-pre-activation behavior": a checkbox or radio shows its new state to
        // the `click` listeners and gets the old one back if one cancels.
        let pre = self.page.as_mut().and_then(|p| {
            let old = p.control_checked(ct)?;
            let radio = p
                .doc
                .get(ct)
                .and_then(|n| n.attr(atoms::TYPE))
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("radio"));
            Some((old, radio))
        });
        if let Some((old, radio)) = pre {
            self.sync_control(ct, None, Some(radio || !old));
        }
        let detail = i32::from(clicks.max(1));
        let ok = self.fire(ct, &mouse("click", at, 0, 0, m, detail, None), out);
        if !ok {
            if let Some((old, _)) = pre {
                self.sync_control(ct, None, Some(old));
            }
            if let Some(p) = self.page.as_mut() {
                p.cancel_press();
            }
            return false;
        }
        if clicks == 2 {
            self.fire(ct, &mouse("dblclick", at, 0, 0, m, 2, None), out);
        }
        true
    }

    /// `keydown`/`keyup` at the key target; `false` if canceled.
    fn key_event(
        &mut self,
        type_: &str,
        key: &Key,
        repeat: bool,
        m: Modifiers,
        out: &mut Vec<FromRenderer>,
    ) -> bool {
        let Some(t) = self.key_target() else {
            return true;
        };
        let (k, code, kc, location) = key_info(key);
        let ev = UiEvent::Key {
            type_,
            key: &k,
            code: &code,
            location,
            mods: m,
            repeat,
            key_code: kc,
            char_code: 0,
        };
        self.fire(t, &ev, out)
    }

    /// `keypress` (one character) and `beforeinput` (a focused text control) for typed
    /// `text`; `false` if either is canceled.
    fn text_events(&mut self, text: &str, out: &mut Vec<FromRenderer>) -> bool {
        let Some(t) = self.key_target() else {
            return true;
        };
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let s = c.to_string();
            let ev = UiEvent::Key {
                type_: "keypress",
                key: &s,
                code: "",
                location: 0,
                mods: Modifiers::default(),
                repeat: false,
                key_code: u32::from(c),
                char_code: u32::from(c),
            };
            if !self.fire(t, &ev, out) {
                return false;
            }
        }
        let editable = self
            .page
            .as_mut()
            .is_some_and(|p| p.focused() == Some(t) && p.control_value(t).is_some());
        if !editable {
            return true;
        }
        let ev = UiEvent::Input {
            type_: "beforeinput",
            data: Some(text),
            input_type: "insertText",
        };
        self.fire(t, &ev, out)
    }

    /// The focused control's value, and (`checks`) every checkable's state.
    pub(super) fn control_snapshot(&mut self, checks: bool) -> Snapshot {
        let Some(p) = self.page.as_mut() else {
            return Snapshot::default();
        };
        if !self.js.as_ref().is_some_and(|s| s.js.has_realm()) {
            return Snapshot::default();
        }
        let value = p.focused().and_then(|f| Some((f, p.control_value(f)?)));
        Snapshot {
            value,
            checks: if checks {
                p.checkable_controls()
            } else {
                Vec::new()
            },
        }
    }

    /// After the default action: tell the realm what the user changed and fire `input` and
    /// `change` for it; then the focus events for a focus move (with `change` for a control
    /// left with a new value).
    pub(super) fn after_input(
        &mut self,
        before: Snapshot,
        kind: &str,
        data: Option<&str>,
        out: &mut Vec<FromRenderer>,
    ) {
        if !self.js.as_ref().is_some_and(|s| s.js.has_realm()) {
            return;
        }
        if let Some((node, old)) = before.value {
            let now = self.page.as_mut().and_then(|p| p.control_value(node));
            if let Some(v) = now.filter(|v| *v != old) {
                self.sync_control(node, Some(&v), None);
                let select = self.page.as_mut().is_some_and(|p| p.is_select(node));
                let ev = UiEvent::Input {
                    type_: "input",
                    data: if select { None } else { data },
                    input_type: if select { "" } else { kind },
                };
                self.fire(node, &ev, out);
                if select {
                    self.fire(node, &UiEvent::Plain { type_: "change" }, out);
                    if let Some((f, val)) = self.dom.focus.as_mut() {
                        if *f == node {
                            *val = Some(v);
                        }
                    }
                }
            }
        }
        if !before.checks.is_empty() {
            let now = self
                .page
                .as_mut()
                .map(|p| p.checkable_controls())
                .unwrap_or_default();
            let mut changed = Vec::new();
            for &(node, checked, radio) in &now {
                let was = before.checks.iter().find(|c| c.0 == node).map(|c| c.1);
                // Also undoes a pre-activation toggle the default action did not make.
                self.sync_control(node, None, Some(checked));
                if was.is_some_and(|w| w != checked) && (checked || !radio) {
                    changed.push(node);
                }
            }
            for node in changed {
                let ev = UiEvent::Input {
                    type_: "input",
                    data: None,
                    input_type: "",
                };
                self.fire(node, &ev, out);
                self.fire(node, &UiEvent::Plain { type_: "change" }, out);
            }
        }
        let focused = self.page.as_ref().and_then(|p| p.focused());
        if self.dom.focus.as_ref().map(|f| f.0) != focused {
            if let Some((node, Some(at_focus))) = self.dom.focus.take() {
                let now = self.page.as_mut().and_then(|p| p.control_value(node));
                if now.is_some_and(|v| v != at_focus) && self.alive(node) {
                    self.fire(node, &UiEvent::Plain { type_: "change" }, out);
                }
            }
            self.on_page(out, |s, d| s.js.set_focus(d, focused));
            self.dom.focus = focused.map(|f| {
                let v = self.page.as_mut().and_then(|p| p.control_value(f));
                (f, v)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_swap_middle_and_secondary() {
        assert_eq!(dom_buttons(0b001), 1);
        assert_eq!(dom_buttons(0b010), 4);
        assert_eq!(dom_buttons(0b100), 2);
        assert_eq!(dom_buttons(0b11000), 0b11000);
    }

    #[test]
    fn key_values() {
        let (k, c, kc, _) = key_info(&Key::Named(NamedKey::Enter));
        assert_eq!((k.as_str(), c.as_str(), kc), ("Enter", "Enter", 13));
        let (k, c, kc, _) = key_info(&Key::Named(NamedKey::Space));
        assert_eq!((k.as_str(), c.as_str(), kc), (" ", "Space", 32));
        let (_, c, kc, _) = key_info(&Key::Named(NamedKey::F(5)));
        assert_eq!((c.as_str(), kc), ("F5", 116));
    }
}
