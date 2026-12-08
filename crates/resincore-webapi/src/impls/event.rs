//! `Event` (DOM §2.2). The event's state lives in the host object's slots, so the
//! collector owns it and nothing is kept on the Rust side.

use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::with_state;
use crate::generated::{EventInit, InterfaceId};
use crate::state::WebState;

const TYPE: usize = 0;
const FLAGS: usize = 1;
const TIME_STAMP: usize = 2;
const TARGET: usize = 3;
const CURRENT_TARGET: usize = 4;
const PHASE: usize = 5;

const BUBBLES: u32 = 1;
const CANCELABLE: u32 = 2;
const COMPOSED: u32 = 4;
const CANCELED: u32 = 8;
const STOP: u32 = 16;
const STOP_IMMEDIATE: u32 = 32;
const TRUSTED: u32 = 64;
const DISPATCH: u32 = 128;
const IN_PASSIVE: u32 = 256;

/// `Event.CAPTURING_PHASE`.
pub(crate) const CAPTURING_PHASE: u16 = 1;
/// `Event.AT_TARGET`.
pub(crate) const AT_TARGET: u16 = 2;
/// `Event.BUBBLING_PHASE`.
pub(crate) const BUBBLING_PHASE: u16 = 3;

fn flags(rt: &Runtime, this: ObjRef) -> u32 {
    rt.host_slot(this, FLAGS).as_number().unwrap_or(0.0) as u32
}

fn set_flag(rt: &mut Runtime, this: ObjRef, flag: u32) {
    let f = flags(rt, this) | flag;
    rt.set_host_slot(this, FLAGS, Value::number(f64::from(f)));
}

fn clear_flag(rt: &mut Runtime, this: ObjRef, flag: u32) {
    let f = flags(rt, this) & !flag;
    rt.set_host_slot(this, FLAGS, Value::number(f64::from(f)));
}

/// A new event the user agent fires (`isTrusted` is true).
pub(crate) fn new_trusted(
    rt: &mut Runtime,
    type_: &str,
    bubbles: bool,
    cancelable: bool,
) -> Result<ObjRef, Exception> {
    let init = EventInit {
        bubbles,
        cancelable,
        composed: false,
    };
    let e = constructor(rt, Value::UNDEFINED, type_.to_string(), init)?;
    set_flag(rt, e, TRUSTED);
    Ok(e)
}

/// A new event object of interface `iface` (its prototype from `new_target` when that is a
/// subclass constructor), initialized with `type_` and the flags.
pub(crate) fn create(
    rt: &mut Runtime,
    iface: InterfaceId,
    new_target: Value,
    type_: &str,
    init: (bool, bool, bool),
) -> Result<ObjRef, Exception> {
    let mut proto = None;
    if let Some(nt) = new_target.as_object() {
        proto = rt.get_property(nt, "prototype")?.as_object();
    }
    let proto = match proto {
        Some(p) => p,
        None => match with_state(rt, |s| s.proto(iface))? {
            Some(p) => p,
            None => rt.object_prototype(),
        },
    };
    let now = with_state(rt, |s: &mut WebState| s.hooks.now())?;
    let o = rt.create_host_object(Some(proto), iface.tag(), 0);
    let mut f = 0;
    for (on, bit) in [(init.0, BUBBLES), (init.1, CANCELABLE), (init.2, COMPOSED)] {
        if on {
            f |= bit;
        }
    }
    let t = rt.create_string(type_);
    rt.set_host_slot(o, TYPE, t);
    rt.set_host_slot(o, FLAGS, Value::number(f64::from(f)));
    rt.set_host_slot(o, TIME_STAMP, Value::number(now));
    rt.set_host_slot(o, TARGET, Value::NULL);
    rt.set_host_slot(o, CURRENT_TARGET, Value::NULL);
    rt.set_host_slot(o, PHASE, Value::number(0.0));
    Ok(o)
}

pub(crate) fn is_dispatching(rt: &Runtime, e: ObjRef) -> bool {
    flags(rt, e) & DISPATCH != 0
}

/// Whether `e` is an `Event` made by the constructor (always initialized).
pub(crate) fn is_initialized(rt: &Runtime, e: ObjRef) -> bool {
    rt.host_slot(e, TYPE).as_string().is_some()
}

pub(crate) fn set_trusted(rt: &mut Runtime, e: ObjRef, trusted: bool) {
    if trusted {
        set_flag(rt, e, TRUSTED);
    } else {
        clear_flag(rt, e, TRUSTED);
    }
}

/// Start dispatching `e` to `target`.
pub(crate) fn begin_dispatch(rt: &mut Runtime, e: ObjRef, target: Value) {
    set_flag(rt, e, DISPATCH);
    rt.set_host_slot(e, TARGET, target);
}

/// The listeners of `current` are about to run in `phase`.
pub(crate) fn set_current(rt: &mut Runtime, e: ObjRef, current: Value, phase: u16) {
    rt.set_host_slot(e, CURRENT_TARGET, current);
    rt.set_host_slot(e, PHASE, Value::number(f64::from(phase)));
}

/// Dispatch is over (DOM §2.9 steps 25–29).
pub(crate) fn end_dispatch(rt: &mut Runtime, e: ObjRef) {
    rt.set_host_slot(e, PHASE, Value::number(0.0));
    rt.set_host_slot(e, CURRENT_TARGET, Value::NULL);
    clear_flag(rt, e, DISPATCH | STOP | STOP_IMMEDIATE | IN_PASSIVE);
}

pub(crate) fn propagation_stopped(rt: &Runtime, e: ObjRef) -> bool {
    flags(rt, e) & STOP != 0
}

pub(crate) fn immediate_stopped(rt: &Runtime, e: ObjRef) -> bool {
    flags(rt, e) & STOP_IMMEDIATE != 0
}

/// A passive listener runs: `preventDefault` does nothing meanwhile.
pub(crate) fn set_passive(rt: &mut Runtime, e: ObjRef, on: bool) {
    if on {
        set_flag(rt, e, IN_PASSIVE);
    } else {
        clear_flag(rt, e, IN_PASSIVE);
    }
}

/// Cancel `e` if it is cancelable and no passive listener runs.
pub(crate) fn cancel(rt: &mut Runtime, e: ObjRef) {
    let f = flags(rt, e);
    if f & CANCELABLE != 0 && f & IN_PASSIVE == 0 {
        set_flag(rt, e, CANCELED);
    }
}

pub(crate) fn constructor(
    rt: &mut Runtime,
    new_target: Value,
    type_: String,
    init: EventInit,
) -> Result<ObjRef, Exception> {
    create(
        rt,
        InterfaceId::Event,
        new_target,
        &type_,
        (init.bubbles, init.cancelable, init.composed),
    )
}

pub(crate) fn type_(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    let v = rt.host_slot(this, TYPE);
    Ok(rt.string_contents(v).unwrap_or_default())
}

pub(crate) fn target(rt: &mut Runtime, this: ObjRef) -> Result<Option<ObjRef>, Exception> {
    Ok(rt.host_slot(this, TARGET).as_object())
}

pub(crate) fn current_target(rt: &mut Runtime, this: ObjRef) -> Result<Option<ObjRef>, Exception> {
    Ok(rt.host_slot(this, CURRENT_TARGET).as_object())
}

pub(crate) fn event_phase(rt: &mut Runtime, this: ObjRef) -> Result<u16, Exception> {
    Ok(rt.host_slot(this, PHASE).as_number().unwrap_or(0.0) as u16)
}

pub(crate) fn stop_propagation(rt: &mut Runtime, this: ObjRef) -> Result<(), Exception> {
    set_flag(rt, this, STOP);
    Ok(())
}

pub(crate) fn stop_immediate_propagation(rt: &mut Runtime, this: ObjRef) -> Result<(), Exception> {
    set_flag(rt, this, STOP | STOP_IMMEDIATE);
    Ok(())
}

pub(crate) fn bubbles(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & BUBBLES != 0)
}

pub(crate) fn cancelable(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & CANCELABLE != 0)
}

pub(crate) fn prevent_default(rt: &mut Runtime, this: ObjRef) -> Result<(), Exception> {
    cancel(rt, this);
    Ok(())
}

pub(crate) fn default_prevented(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & CANCELED != 0)
}

pub(crate) fn composed(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & COMPOSED != 0)
}

pub(crate) fn is_trusted(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & TRUSTED != 0)
}

pub(crate) fn time_stamp(rt: &mut Runtime, this: ObjRef) -> Result<f64, Exception> {
    Ok(rt.host_slot(this, TIME_STAMP).as_number().unwrap_or(0.0))
}

pub(crate) fn src_element(rt: &mut Runtime, this: ObjRef) -> Result<Option<ObjRef>, Exception> {
    target(rt, this)
}

/// `composedPath()`: the event path while it is dispatched, else empty.
pub(crate) fn composed_path(rt: &mut Runtime, this: ObjRef) -> Result<Value, Exception> {
    let mut items = Vec::new();
    if is_dispatching(rt, this) {
        let t = rt.host_slot(this, TARGET);
        let ty = type_(rt, this)?;
        if let Some(o) = t.as_object() {
            let target = if o == rt.global_object() {
                super::event_target::Target::Window
            } else {
                super::event_target::Target::Object(o)
            };
            for p in super::event_target::path(rt, target, &ty)? {
                items.push(match p {
                    super::event_target::Target::Window => Value::object(rt.global_object()),
                    super::event_target::Target::Object(o) => Value::object(o),
                });
            }
        }
    }
    Ok(Value::object(rt.create_array(items)))
}

pub(crate) fn cancel_bubble(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(propagation_stopped(rt, this))
}

pub(crate) fn set_cancel_bubble(rt: &mut Runtime, this: ObjRef, v: bool) -> Result<(), Exception> {
    if v {
        set_flag(rt, this, STOP);
    }
    Ok(())
}

pub(crate) fn return_value(rt: &mut Runtime, this: ObjRef) -> Result<bool, Exception> {
    Ok(flags(rt, this) & CANCELED == 0)
}

pub(crate) fn set_return_value(rt: &mut Runtime, this: ObjRef, v: bool) -> Result<(), Exception> {
    if !v {
        cancel(rt, this);
    }
    Ok(())
}

/// `initEvent()` (legacy): re-initialize an event that is not being dispatched.
pub(crate) fn init_event(
    rt: &mut Runtime,
    this: ObjRef,
    type_: String,
    bubbles: bool,
    cancelable: bool,
) -> Result<(), Exception> {
    if is_dispatching(rt, this) {
        return Ok(());
    }
    let keep = flags(rt, this) & (TRUSTED | COMPOSED);
    let mut f = keep;
    if bubbles {
        f |= BUBBLES;
    }
    if cancelable {
        f |= CANCELABLE;
    }
    rt.set_host_slot(this, FLAGS, Value::number(f64::from(f)));
    let t = rt.create_string(&type_);
    rt.set_host_slot(this, TYPE, t);
    rt.set_host_slot(this, TARGET, Value::NULL);
    Ok(())
}

/// An event `document.createEvent` makes: not initialized until `initEvent`.
pub(crate) fn create_uninitialized(
    rt: &mut Runtime,
    iface: InterfaceId,
) -> Result<ObjRef, Exception> {
    let e = create(rt, iface, Value::UNDEFINED, "", (false, false, false))?;
    rt.set_host_slot(e, TYPE, Value::UNDEFINED);
    Ok(e)
}
