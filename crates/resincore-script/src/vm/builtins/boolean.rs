//! `Boolean` and `Boolean.prototype`.

use crate::vm::heap::ObjClass;
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let bp = rt.intr.boolean_proto;
    let c = rt.make_ctor("Boolean", 1, boolean_ctor, bp);
    rt.set_global_prop("Boolean", Value::object(c));
    rt.define_method(bp, "toString", 0, to_string);
    rt.define_method(bp, "valueOf", 0, value_of);
}

fn boolean_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let b = rt.to_boolean(v);
    if ci.new_target.is_undefined() {
        return Ok(Value::bool(b));
    }
    let bp = rt.intr.boolean_proto;
    let p = rt.proto_from_ctor(ci.new_target, bp)?;
    Ok(Value::object(rt.alloc_obj(Some(p), ObjClass::Boolean(b))))
}

fn this_bool(rt: &mut Runtime, v: Value) -> JsResult<bool> {
    if let Some(b) = v.as_bool() {
        return Ok(b);
    }
    if let Kind::Object(o) = v.kind() {
        if let Some(ObjClass::Boolean(b)) = rt.heap.obj(o).map(|x| &x.class) {
            return Ok(*b);
        }
    }
    Err(rt.type_error("Boolean.prototype method called on incompatible receiver"))
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let b = this_bool(rt, ci.this)?;
    Ok(Value::string(if b {
        rt.names.true_
    } else {
        rt.names.false_
    }))
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::bool(this_bool(rt, ci.this)?))
}
