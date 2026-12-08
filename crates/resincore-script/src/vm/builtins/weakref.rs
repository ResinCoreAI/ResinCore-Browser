//! `WeakRef` and `FinalizationRegistry` (ECMA-262 §26.1, §26.2).
//!
//! The engine keeps both targets alive: a `WeakRef` holds its target strongly and a
//! registry never runs its cleanup callback. The specification allows this (whether and
//! when a target is collected is implementation-defined, §9.10), and it keeps collection
//! unobservable, so scripts behave the same under every GC schedule.

use crate::vm::heap::{CONFIGURABLE, ObjClass, PropKey};
use crate::vm::interp::CallInfo;
use crate::vm::object::same_value;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);

    let wrp = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.weakref_proto = wrp;
    let c = rt.make_ctor("WeakRef", 1, weakref_ctor, wrp);
    rt.set_global_prop("WeakRef", Value::object(c));
    rt.define_method(wrp, "deref", 0, weakref_deref);
    let t = rt.new_str("WeakRef");
    rt.put(wrp, tag, t, CONFIGURABLE);

    let frp = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.finreg_proto = frp;
    let c = rt.make_ctor("FinalizationRegistry", 1, finreg_ctor, frp);
    rt.set_global_prop("FinalizationRegistry", Value::object(c));
    rt.define_method(frp, "register", 2, finreg_register);
    rt.define_method(frp, "unregister", 1, finreg_unregister);
    let t = rt.new_str("FinalizationRegistry");
    rt.put(frp, tag, t, CONFIGURABLE);
}

fn weakref_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor WeakRef requires 'new'"));
    }
    let target = rt.arg(ci, 0);
    if !target.is_object() {
        return Err(rt.type_error("WeakRef: target must be an object"));
    }
    let fallback = rt.intr.weakref_proto;
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let o = rt.alloc_obj(Some(proto), ObjClass::WeakRef(target));
    Ok(Value::object(o))
}

fn weakref_deref(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    match ci
        .this
        .as_object()
        .and_then(|o| rt.heap.obj(o))
        .map(|o| &o.class)
    {
        Some(ObjClass::WeakRef(t)) => Ok(*t),
        _ => Err(rt.type_error("WeakRef.prototype.deref called on incompatible receiver")),
    }
}

fn finreg_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor FinalizationRegistry requires 'new'"));
    }
    let cleanup = rt.arg(ci, 0);
    if !rt.is_callable(cleanup) {
        return Err(rt.type_error("FinalizationRegistry: cleanup must be callable"));
    }
    let fallback = rt.intr.finreg_proto;
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let o = rt.alloc_obj(
        Some(proto),
        ObjClass::FinalizationRegistry(Box::new((cleanup, Vec::new()))),
    );
    Ok(Value::object(o))
}

/// The registry object of `this`, or a `TypeError` for another receiver.
fn registry(rt: &mut Runtime, this: Value, m: &str) -> JsResult<ObjRef> {
    if let Some(o) = this.as_object() {
        if matches!(
            rt.heap.obj(o).map(|x| &x.class),
            Some(ObjClass::FinalizationRegistry(_))
        ) {
            return Ok(o);
        }
    }
    Err(rt.type_error(&format!(
        "FinalizationRegistry.prototype.{m} called on incompatible receiver"
    )))
}

fn tokens_mut(rt: &mut Runtime, o: ObjRef) -> Option<&mut Vec<Value>> {
    match rt.heap.obj_mut(o).map(|x| &mut x.class) {
        Some(ObjClass::FinalizationRegistry(d)) => Some(&mut d.1),
        _ => None,
    }
}

fn finreg_register(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = registry(rt, ci.this, "register")?;
    let target = rt.arg(ci, 0);
    let held = rt.arg(ci, 1);
    let token = rt.arg(ci, 2);
    if !target.is_object() {
        return Err(rt.type_error("FinalizationRegistry.prototype.register: invalid target"));
    }
    if same_value(target, held) {
        return Err(rt.type_error(
            "FinalizationRegistry.prototype.register: target and holdings must not be the same",
        ));
    }
    if !(token.is_object() || token.is_undefined()) {
        return Err(
            rt.type_error("FinalizationRegistry.prototype.register: invalid unregister token")
        );
    }
    if token.is_object() {
        let full = tokens_mut(rt, o).is_some_and(|t| t.len() >= 1 << 20);
        if full {
            return Err(rt.range_error("FinalizationRegistry: too many registrations"));
        }
        if let Some(t) = tokens_mut(rt, o) {
            t.push(token);
        }
    }
    Ok(Value::UNDEFINED)
}

fn finreg_unregister(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = registry(rt, ci.this, "unregister")?;
    let token = rt.arg(ci, 0);
    if !token.is_object() {
        return Err(
            rt.type_error("FinalizationRegistry.prototype.unregister: invalid unregister token")
        );
    }
    let removed = tokens_mut(rt, o).is_some_and(|t| {
        let before = t.len();
        t.retain(|&x| x != token);
        t.len() != before
    });
    Ok(Value::bool(removed))
}
