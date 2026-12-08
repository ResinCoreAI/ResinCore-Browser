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

fn flags(rt: &Runtime, this: ObjRef) -> u32 {
    rt.host_slot(this, FLAGS).as_number().unwrap_or(0.0) as u32
}

fn set_flag(rt: &mut Runtime, this: ObjRef, flag: u32) {
    let f = flags(rt, this) | flag;
    rt.set_host_slot(this, FLAGS, Value::number(f64::from(f)));
}

pub(crate) fn constructor(
    rt: &mut Runtime,
    new_target: Value,
    type_: String,
    init: EventInit,
) -> Result<ObjRef, Exception> {
    // The prototype from new.target (subclasses), else Event.prototype.
    let mut proto = None;
    if let Some(nt) = new_target.as_object() {
        proto = rt.get_property(nt, "prototype")?.as_object();
    }
    let proto = match proto {
        Some(p) => p,
        None => match with_state(rt, |s| s.proto(InterfaceId::Event))? {
            Some(p) => p,
            None => rt.object_prototype(),
        },
    };
    let now = with_state(rt, |s: &mut WebState| s.hooks.now())?;
    let o = rt.create_host_object(Some(proto), InterfaceId::Event.tag(), 0);
    let mut f = 0;
    for (on, bit) in [
        (init.bubbles, BUBBLES),
        (init.cancelable, CANCELABLE),
        (init.composed, COMPOSED),
    ] {
        if on {
            f |= bit;
        }
    }
    let t = rt.create_string(&type_);
    rt.set_host_slot(o, TYPE, t);
    rt.set_host_slot(o, FLAGS, Value::number(f64::from(f)));
    rt.set_host_slot(o, TIME_STAMP, Value::number(now));
    rt.set_host_slot(o, TARGET, Value::NULL);
    rt.set_host_slot(o, CURRENT_TARGET, Value::NULL);
    rt.set_host_slot(o, PHASE, Value::number(0.0));
    Ok(o)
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
    if flags(rt, this) & CANCELABLE != 0 {
        set_flag(rt, this, CANCELED);
    }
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
