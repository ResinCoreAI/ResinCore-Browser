//! UI Events (`UIEvent`, `MouseEvent`, `PointerEvent`, `WheelEvent`, `KeyboardEvent`,
//! `FocusEvent`, `InputEvent`) and `CustomEvent`. Their fields live in host slots after
//! `Event`'s own, and the trusted events the host fires ([`crate::UiEvent`]) are built here.

use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::event;
use crate::binding::wrap_node;
use crate::generated::InterfaceId;
use crate::{Modifiers, UiEvent};

// Host slots (after the 0..8 of `Event`).
const VIEW: usize = 8;
const DETAIL: usize = 9;
const SCREEN_X: usize = 10;
const SCREEN_Y: usize = 11;
const CLIENT_X: usize = 12;
const CLIENT_Y: usize = 13;
const MOVEMENT_X: usize = 14;
const MOVEMENT_Y: usize = 15;
const MODS: usize = 16;
const BUTTON: usize = 17;
const BUTTONS: usize = 18;
const RELATED: usize = 19;
// Pointer and wheel fields share the slots after the mouse ones.
const EXTRA_0: usize = 20;
const EXTRA_1: usize = 21;
const EXTRA_2: usize = 22;
const EXTRA_3: usize = 23;
const EXTRA_4: usize = 24;
const EXTRA_5: usize = 25;
// Keyboard and input events reuse the mouse slots for their own fields.
const KEY: usize = 10;
const CODE: usize = 11;
const LOCATION: usize = 12;
const REPEAT: usize = 13;
const COMPOSING: usize = 14;
const CHAR_CODE: usize = 15;
const KEY_CODE: usize = 17;
const DATA: usize = 10;
const INPUT_TYPE: usize = 12;

fn num(rt: &Runtime, o: ObjRef, slot: usize) -> f64 {
    rt.host_slot(o, slot).as_number().unwrap_or(0.0)
}

fn boolean(rt: &Runtime, o: ObjRef, slot: usize) -> bool {
    rt.host_slot(o, slot) == Value::TRUE
}

fn string(rt: &Runtime, o: ObjRef, slot: usize) -> String {
    rt.string_contents(rt.host_slot(o, slot))
        .unwrap_or_default()
}

fn set_num(rt: &mut Runtime, o: ObjRef, slot: usize, v: f64) {
    rt.set_host_slot(o, slot, Value::number(v));
}

fn set_bool(rt: &mut Runtime, o: ObjRef, slot: usize, v: bool) {
    rt.set_host_slot(o, slot, Value::bool(v));
}

fn set_str(rt: &mut Runtime, o: ObjRef, slot: usize, v: &str) {
    let s = rt.create_string(v);
    rt.set_host_slot(o, slot, s);
}

fn mods_bits(m: Modifiers) -> f64 {
    f64::from(
        u8::from(m.ctrl) | u8::from(m.shift) << 1 | u8::from(m.alt) << 2 | u8::from(m.meta) << 3,
    )
}

fn has_mod(rt: &Runtime, o: ObjRef, bit: u32) -> bool {
    (num(rt, o, MODS) as u32) & bit != 0
}

/// `getModifierState`.
fn modifier_state(rt: &Runtime, o: ObjRef, key: &str) -> bool {
    match key {
        "Control" => has_mod(rt, o, 1),
        "Shift" => has_mod(rt, o, 2),
        "Alt" => has_mod(rt, o, 4),
        "Meta" => has_mod(rt, o, 8),
        _ => false,
    }
}

/// The `view` and `detail` of a UI event.
fn init_ui(rt: &mut Runtime, o: ObjRef, view: Option<Value>, detail: i32) {
    rt.set_host_slot(o, VIEW, view.unwrap_or(Value::NULL));
    set_num(rt, o, DETAIL, f64::from(detail));
}

#[allow(clippy::too_many_arguments)]
fn init_mouse(
    rt: &mut Runtime,
    o: ObjRef,
    screen: (f64, f64),
    client: (f64, f64),
    movement: (f64, f64),
    mods: f64,
    button: i32,
    buttons: u16,
    related: Option<ObjRef>,
) {
    set_num(rt, o, SCREEN_X, screen.0);
    set_num(rt, o, SCREEN_Y, screen.1);
    set_num(rt, o, CLIENT_X, client.0);
    set_num(rt, o, CLIENT_Y, client.1);
    set_num(rt, o, MOVEMENT_X, movement.0);
    set_num(rt, o, MOVEMENT_Y, movement.1);
    set_num(rt, o, MODS, mods);
    set_num(rt, o, BUTTON, f64::from(button));
    set_num(rt, o, BUTTONS, f64::from(buttons));
    rt.set_host_slot(o, RELATED, related.map_or(Value::NULL, Value::object));
}

fn mods_of(ctrl: bool, shift: bool, alt: bool, meta: bool) -> f64 {
    mods_bits(Modifiers {
        ctrl,
        shift,
        alt,
        meta,
    })
}

/// Bubbles and cancelable of a trusted event of type `t` (UI Events §4, HTML).
fn flags_of(t: &str) -> (bool, bool) {
    match t {
        "mouseenter" | "mouseleave" | "pointerenter" | "pointerleave" => (false, false),
        "focus" | "blur" | "load" | "error" => (false, false),
        "focusin" | "focusout" | "input" | "change" | "pointerout" | "pointerover"
        | "gotpointercapture" | "lostpointercapture" | "pointercancel" | "select" => (true, false),
        _ => (true, true),
    }
}

/// A trusted event the host fires (`isTrusted` true, composed).
pub(crate) fn trusted(rt: &mut Runtime, ev: &UiEvent<'_>) -> Result<ObjRef, Exception> {
    let window = Some(Value::object(rt.global_object()));
    let related =
        |rt: &mut Runtime, n: Option<resincore_dom::NodeId>| -> Result<Option<ObjRef>, Exception> {
            Ok(match n {
                Some(n) => wrap_node(rt, n)?.as_object(),
                None => None,
            })
        };
    let o = match *ev {
        UiEvent::Mouse {
            type_,
            x,
            y,
            button,
            buttons,
            mods,
            detail,
            related: rel,
        } => {
            let pointer = type_.starts_with("pointer");
            let iface = if pointer {
                InterfaceId::PointerEvent
            } else {
                InterfaceId::MouseEvent
            };
            let (b, c) = flags_of(type_);
            let o = event::create(rt, iface, Value::UNDEFINED, type_, (b, c, true))?;
            init_ui(rt, o, window, detail);
            let rel = related(rt, rel)?;
            init_mouse(
                rt,
                o,
                (x, y),
                (x, y),
                (0.0, 0.0),
                mods_bits(mods),
                button,
                buttons,
                rel,
            );
            if pointer {
                set_num(rt, o, EXTRA_0, 1.0);
                set_num(rt, o, EXTRA_1, 1.0);
                set_num(rt, o, EXTRA_2, 1.0);
                set_num(rt, o, EXTRA_3, if buttons != 0 { 0.5 } else { 0.0 });
                set_str(rt, o, EXTRA_4, "mouse");
                set_bool(rt, o, EXTRA_5, true);
            }
            o
        }
        UiEvent::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            delta_mode,
            mods,
        } => {
            let o = event::create(
                rt,
                InterfaceId::WheelEvent,
                Value::UNDEFINED,
                "wheel",
                (true, true, true),
            )?;
            init_ui(rt, o, window, 0);
            init_mouse(
                rt,
                o,
                (x, y),
                (x, y),
                (0.0, 0.0),
                mods_bits(mods),
                0,
                0,
                None,
            );
            set_num(rt, o, EXTRA_0, delta_x);
            set_num(rt, o, EXTRA_1, delta_y);
            set_num(rt, o, EXTRA_2, 0.0);
            set_num(rt, o, EXTRA_3, f64::from(delta_mode));
            o
        }
        UiEvent::Key {
            type_,
            key,
            code,
            location,
            mods,
            repeat,
            key_code,
            char_code,
        } => {
            let o = event::create(
                rt,
                InterfaceId::KeyboardEvent,
                Value::UNDEFINED,
                type_,
                (true, true, true),
            )?;
            init_ui(rt, o, window, 0);
            set_str(rt, o, KEY, key);
            set_str(rt, o, CODE, code);
            set_num(rt, o, LOCATION, f64::from(location));
            set_num(rt, o, MODS, mods_bits(mods));
            set_bool(rt, o, REPEAT, repeat);
            set_bool(rt, o, COMPOSING, false);
            set_num(rt, o, CHAR_CODE, f64::from(char_code));
            set_num(rt, o, KEY_CODE, f64::from(key_code));
            o
        }
        UiEvent::Focus {
            type_,
            related: rel,
        } => {
            let (b, c) = flags_of(type_);
            let o = event::create(
                rt,
                InterfaceId::FocusEvent,
                Value::UNDEFINED,
                type_,
                (b, c, true),
            )?;
            init_ui(rt, o, window, 0);
            let rel = related(rt, rel)?;
            rt.set_host_slot(o, RELATED, rel.map_or(Value::NULL, Value::object));
            o
        }
        UiEvent::Input {
            type_,
            data,
            input_type,
        } => {
            let (b, c) = if type_ == "beforeinput" {
                (true, true)
            } else {
                (true, false)
            };
            let o = event::create(
                rt,
                InterfaceId::InputEvent,
                Value::UNDEFINED,
                type_,
                (b, c, true),
            )?;
            init_ui(rt, o, window, 0);
            match data {
                Some(d) => set_str(rt, o, DATA, d),
                None => {
                    rt.set_host_slot(o, DATA, Value::NULL);
                }
            };
            set_bool(rt, o, COMPOSING, false);
            set_str(rt, o, INPUT_TYPE, input_type);
            o
        }
        UiEvent::Plain { type_ } => {
            let (b, c) = flags_of(type_);
            event::create(
                rt,
                InterfaceId::Event,
                Value::UNDEFINED,
                type_,
                (b, c, false),
            )?
        }
    };
    event::set_trusted(rt, o, true);
    Ok(o)
}

/// A synthetic `click` from `HTMLElement.click()` (not trusted).
pub(crate) fn synthetic_click(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    let o = event::create(
        rt,
        InterfaceId::PointerEvent,
        Value::UNDEFINED,
        "click",
        (true, true, true),
    )?;
    let window = Some(Value::object(rt.global_object()));
    init_ui(rt, o, window, 1);
    init_mouse(rt, o, (0.0, 0.0), (0.0, 0.0), (0.0, 0.0), 0.0, 0, 0, None);
    set_str(rt, o, EXTRA_4, "");
    Ok(o)
}

pub(crate) mod ui_event {
    use super::*;
    use crate::generated::UIEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        init: UIEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::UIEvent,
            new_target,
            &type_,
            (init.bubbles, init.cancelable, init.composed),
        )?;
        init_ui(rt, o, init.view, init.detail);
        Ok(o)
    }

    pub(crate) fn view(rt: &mut Runtime, this: ObjRef) -> Result<Value, Exception> {
        Ok(rt.host_slot(this, VIEW))
    }

    pub(crate) fn detail(rt: &mut Runtime, this: ObjRef) -> Result<i32, Exception> {
        Ok(num(rt, this, DETAIL) as i32)
    }

    /// `which` (legacy): the key code of a key event, the button + 1 of a mouse event.
    pub(crate) fn which(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
        let tag = rt
            .host_info(Value::object(this))
            .and_then(|(t, _)| InterfaceId::from_tag(t));
        Ok(match tag {
            Some(InterfaceId::KeyboardEvent) => num(rt, this, KEY_CODE) as u32,
            Some(t) if t.inherits(InterfaceId::MouseEvent) => {
                (num(rt, this, BUTTON) + 1.0).max(0.0) as u32
            }
            _ => 0,
        })
    }
}

pub(crate) mod mouse_event {
    use super::*;
    use crate::generated::MouseEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: MouseEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::MouseEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        let mods = mods_of(i.ctrl_key, i.shift_key, i.alt_key, i.meta_key);
        init_mouse(
            rt,
            o,
            (i.screen_x, i.screen_y),
            (i.client_x, i.client_y),
            (i.movement_x, i.movement_y),
            mods,
            i.button,
            i.buttons,
            i.related_target,
        );
        Ok(o)
    }

    pub(crate) fn screen_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, SCREEN_X))
    }
    pub(crate) fn screen_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, SCREEN_Y))
    }
    pub(crate) fn client_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_X))
    }
    pub(crate) fn client_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_Y))
    }
    /// The page is not scrolled as far as the realm knows (geometry is WP-W4).
    pub(crate) fn page_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_X))
    }
    pub(crate) fn page_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_Y))
    }
    pub(crate) fn offset_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_X))
    }
    pub(crate) fn offset_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_Y))
    }
    pub(crate) fn x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_X))
    }
    pub(crate) fn y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, CLIENT_Y))
    }
    pub(crate) fn movement_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, MOVEMENT_X))
    }
    pub(crate) fn movement_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, MOVEMENT_Y))
    }
    pub(crate) fn ctrl_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 1))
    }
    pub(crate) fn shift_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 2))
    }
    pub(crate) fn alt_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 4))
    }
    pub(crate) fn meta_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 8))
    }
    pub(crate) fn button(rt: &mut Runtime, this: ObjRef) -> Result<i32, Exception> {
        Ok(num(rt, this, BUTTON) as i32)
    }
    pub(crate) fn buttons(rt: &mut Runtime, this: ObjRef) -> Result<u16, Exception> {
        Ok(num(rt, this, BUTTONS) as u16)
    }
    pub(crate) fn related_target(
        rt: &mut Runtime,
        this: ObjRef,
    ) -> Result<Option<ObjRef>, Exception> {
        Ok(rt.host_slot(this, RELATED).as_object())
    }
    pub(crate) fn get_modifier_state(
        rt: &mut Runtime,
        this: ObjRef,
        key: String,
    ) -> Result<bool, Exception> {
        Ok(modifier_state(rt, this, &key))
    }
}

pub(crate) mod pointer_event {
    use super::*;
    use crate::generated::PointerEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: PointerEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::PointerEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        let mods = mods_of(i.ctrl_key, i.shift_key, i.alt_key, i.meta_key);
        init_mouse(
            rt,
            o,
            (i.screen_x, i.screen_y),
            (i.client_x, i.client_y),
            (i.movement_x, i.movement_y),
            mods,
            i.button,
            i.buttons,
            i.related_target,
        );
        set_num(rt, o, EXTRA_0, f64::from(i.pointer_id));
        set_num(rt, o, EXTRA_1, i.width);
        set_num(rt, o, EXTRA_2, i.height);
        set_num(rt, o, EXTRA_3, i.pressure);
        set_str(rt, o, EXTRA_4, &i.pointer_type);
        set_bool(rt, o, EXTRA_5, i.is_primary);
        Ok(o)
    }

    pub(crate) fn pointer_id(rt: &mut Runtime, this: ObjRef) -> Result<i32, Exception> {
        Ok(num(rt, this, EXTRA_0) as i32)
    }
    pub(crate) fn width(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_1))
    }
    pub(crate) fn height(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_2))
    }
    pub(crate) fn pressure(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_3))
    }
    pub(crate) fn pointer_type(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
        Ok(string(rt, this, EXTRA_4))
    }
    pub(crate) fn is_primary(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(boolean(rt, this, EXTRA_5))
    }
}

pub(crate) mod wheel_event {
    use super::*;
    use crate::generated::WheelEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: WheelEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::WheelEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        let mods = mods_of(i.ctrl_key, i.shift_key, i.alt_key, i.meta_key);
        init_mouse(
            rt,
            o,
            (i.screen_x, i.screen_y),
            (i.client_x, i.client_y),
            (i.movement_x, i.movement_y),
            mods,
            i.button,
            i.buttons,
            i.related_target,
        );
        set_num(rt, o, EXTRA_0, i.delta_x);
        set_num(rt, o, EXTRA_1, i.delta_y);
        set_num(rt, o, EXTRA_2, i.delta_z);
        set_num(rt, o, EXTRA_3, f64::from(i.delta_mode));
        Ok(o)
    }

    pub(crate) fn delta_x(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_0))
    }
    pub(crate) fn delta_y(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_1))
    }
    pub(crate) fn delta_z(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
        Ok(num(rt, this, EXTRA_2))
    }
    pub(crate) fn delta_mode(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
        Ok(num(rt, this, EXTRA_3) as u32)
    }
}

pub(crate) mod keyboard_event {
    use super::*;
    use crate::generated::KeyboardEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: KeyboardEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::KeyboardEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        set_str(rt, o, KEY, &i.key);
        set_str(rt, o, CODE, &i.code);
        set_num(rt, o, LOCATION, f64::from(i.location));
        set_num(
            rt,
            o,
            MODS,
            mods_of(i.ctrl_key, i.shift_key, i.alt_key, i.meta_key),
        );
        set_bool(rt, o, REPEAT, i.repeat);
        set_bool(rt, o, COMPOSING, i.is_composing);
        set_num(rt, o, CHAR_CODE, f64::from(i.char_code));
        set_num(rt, o, KEY_CODE, f64::from(i.key_code));
        Ok(o)
    }

    pub(crate) fn key(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
        Ok(string(rt, this, KEY))
    }
    pub(crate) fn code(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
        Ok(string(rt, this, CODE))
    }
    pub(crate) fn location(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
        Ok(num(rt, this, LOCATION) as u32)
    }
    pub(crate) fn ctrl_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 1))
    }
    pub(crate) fn shift_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 2))
    }
    pub(crate) fn alt_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 4))
    }
    pub(crate) fn meta_key(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(has_mod(rt, this, 8))
    }
    pub(crate) fn repeat(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(boolean(rt, this, REPEAT))
    }
    pub(crate) fn is_composing(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(boolean(rt, this, COMPOSING))
    }
    pub(crate) fn char_code(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
        Ok(num(rt, this, CHAR_CODE) as u32)
    }
    pub(crate) fn key_code(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
        Ok(num(rt, this, KEY_CODE) as u32)
    }
    pub(crate) fn get_modifier_state(
        rt: &mut Runtime,
        this: ObjRef,
        key: String,
    ) -> Result<bool, Exception> {
        Ok(modifier_state(rt, this, &key))
    }
}

pub(crate) mod focus_event {
    use super::*;
    use crate::generated::FocusEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: FocusEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::FocusEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        rt.set_host_slot(
            o,
            RELATED,
            i.related_target.map_or(Value::NULL, Value::object),
        );
        Ok(o)
    }

    pub(crate) fn related_target(
        rt: &mut Runtime,
        this: ObjRef,
    ) -> Result<Option<ObjRef>, Exception> {
        Ok(rt.host_slot(this, RELATED).as_object())
    }
}

pub(crate) mod input_event {
    use super::*;
    use crate::generated::InputEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: InputEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::InputEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        init_ui(rt, o, i.view, i.detail);
        match &i.data {
            Some(d) => set_str(rt, o, DATA, d),
            None => {
                rt.set_host_slot(o, DATA, Value::NULL);
            }
        };
        set_bool(rt, o, COMPOSING, i.is_composing);
        set_str(rt, o, INPUT_TYPE, &i.input_type);
        Ok(o)
    }

    pub(crate) fn data(rt: &mut Runtime, this: ObjRef) -> Result<Option<String>, Exception> {
        let v = rt.host_slot(this, DATA);
        Ok(rt.string_contents(v))
    }
    pub(crate) fn is_composing(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
        Ok(boolean(rt, this, COMPOSING))
    }
    pub(crate) fn input_type(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
        Ok(string(rt, this, INPUT_TYPE))
    }
}

pub(crate) mod custom_event {
    use super::*;
    use crate::generated::CustomEventInit;

    pub(crate) fn constructor(
        rt: &mut Runtime,
        new_target: Value,
        type_: String,
        i: CustomEventInit,
    ) -> Result<ObjRef, Exception> {
        let o = event::create(
            rt,
            InterfaceId::CustomEvent,
            new_target,
            &type_,
            (i.bubbles, i.cancelable, i.composed),
        )?;
        rt.set_host_slot(o, DETAIL, i.detail.unwrap_or(Value::NULL));
        Ok(o)
    }

    pub(crate) fn detail(rt: &mut Runtime, this: ObjRef) -> Result<Value, Exception> {
        Ok(rt.host_slot(this, DETAIL))
    }

    pub(crate) fn init_custom_event(
        rt: &mut Runtime,
        this: ObjRef,
        type_: String,
        bubbles: bool,
        cancelable: bool,
        detail: Value,
    ) -> Result<(), Exception> {
        event::init_event(rt, this, type_, bubbles, cancelable)?;
        rt.set_host_slot(this, DETAIL, detail);
        Ok(())
    }
}
