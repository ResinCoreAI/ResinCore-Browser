//! `Reflect` (ECMA-262 §28.1).

use crate::vm::heap::{CONFIGURABLE, PropKey};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let r = rt.alloc_obj(Some(op), crate::vm::heap::ObjClass::Ordinary);
    rt.set_global_prop("Reflect", Value::object(r));
    rt.define_method(r, "apply", 3, apply);
    rt.define_method(r, "construct", 2, construct);
    rt.define_method(r, "defineProperty", 3, define_property);
    rt.define_method(r, "deleteProperty", 2, delete_property);
    rt.define_method(r, "get", 2, get);
    rt.define_method(
        r,
        "getOwnPropertyDescriptor",
        2,
        get_own_property_descriptor,
    );
    rt.define_method(r, "getPrototypeOf", 1, get_prototype_of);
    rt.define_method(r, "has", 2, has);
    rt.define_method(r, "isExtensible", 1, is_extensible);
    rt.define_method(r, "ownKeys", 1, own_keys);
    rt.define_method(r, "preventExtensions", 1, prevent_extensions);
    rt.define_method(r, "set", 3, set);
    rt.define_method(r, "setPrototypeOf", 2, set_prototype_of);
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let t = rt.new_str("Reflect");
    rt.put(r, tag, t, CONFIGURABLE);
}

fn target(rt: &mut Runtime, ci: &CallInfo, method: &str) -> JsResult<ObjRef> {
    match rt.arg(ci, 0).as_object() {
        Some(o) => Ok(o),
        None => Err(rt.type_error(&format!("Reflect.{method} called on non-object"))),
    }
}

fn key_arg(rt: &mut Runtime, ci: &CallInfo) -> JsResult<PropKey> {
    let k = rt.arg(ci, 1);
    rt.to_property_key(k)
}

fn apply(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let f = rt.arg(ci, 0);
    if !rt.is_callable(f) {
        return Err(rt.type_error("Reflect.apply target is not a function"));
    }
    let this = rt.arg(ci, 1);
    let list = rt.arg(ci, 2);
    if list.as_object().is_none() {
        return Err(rt.type_error("CreateListFromArrayLike called on non-object"));
    }
    let args = rt.list_from_array_like(list)?;
    rt.call(f, this, &args)
}

fn construct(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let f = rt.arg(ci, 0);
    if !rt.is_constructor(f) {
        return Err(rt.type_error("Reflect.construct target is not a constructor"));
    }
    let nt = if ci.argc > 2 { rt.arg(ci, 2) } else { f };
    if !rt.is_constructor(nt) {
        return Err(rt.type_error("Reflect.construct newTarget is not a constructor"));
    }
    let list = rt.arg(ci, 1);
    if list.as_object().is_none() {
        return Err(rt.type_error("CreateListFromArrayLike called on non-object"));
    }
    let args = rt.list_from_array_like(list)?;
    rt.construct(f, &args, Some(nt))
}

fn define_property(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "defineProperty")?;
    let k = key_arg(rt, ci)?;
    let dv = rt.arg(ci, 2);
    let d = rt.to_property_descriptor(dv)?;
    Ok(Value::bool(rt.define_own_property(o, k, d)?))
}

fn delete_property(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "deleteProperty")?;
    let k = key_arg(rt, ci)?;
    Ok(Value::bool(rt.delete(o, k)?))
}

fn get(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "get")?;
    let k = key_arg(rt, ci)?;
    let receiver = if ci.argc > 2 {
        rt.arg(ci, 2)
    } else {
        Value::object(o)
    };
    rt.get_with(o, k, receiver)
}

fn get_own_property_descriptor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "getOwnPropertyDescriptor")?;
    let k = key_arg(rt, ci)?;
    let p = rt.get_own_property(o, k)?;
    Ok(rt.property_descriptor_object(p))
}

fn get_prototype_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "getPrototypeOf")?;
    Ok(rt.get_prototype_of(o)?.map_or(Value::NULL, Value::object))
}

fn has(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "has")?;
    let k = key_arg(rt, ci)?;
    Ok(Value::bool(rt.has_property(o, k)?))
}

fn is_extensible(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "isExtensible")?;
    Ok(Value::bool(rt.is_extensible(o)?))
}

fn own_keys(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "ownKeys")?;
    let keys = rt.own_keys(o)?;
    let vals: Vec<Value> = keys.into_iter().map(|k| rt.key_to_value(k)).collect();
    Ok(Value::object(rt.new_array(vals)))
}

fn prevent_extensions(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "preventExtensions")?;
    Ok(Value::bool(rt.prevent_extensions(o)?))
}

fn set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "set")?;
    let k = key_arg(rt, ci)?;
    let v = rt.arg(ci, 2);
    let receiver = if ci.argc > 3 {
        rt.arg(ci, 3)
    } else {
        Value::object(o)
    };
    Ok(Value::bool(rt.set_with(o, k, v, receiver)?))
}

fn set_prototype_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = target(rt, ci, "setPrototypeOf")?;
    let p = rt.arg(ci, 1);
    let proto = match p.as_object() {
        Some(p) => Some(p),
        None if p == Value::NULL => None,
        None => return Err(rt.type_error("Object prototype may only be an Object or null")),
    };
    Ok(Value::bool(rt.set_prototype_of(o, proto)?))
}
