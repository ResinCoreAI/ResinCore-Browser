//! `Error` and the native errors.

use crate::vm::heap::{ObjClass, PropKey, WC};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let ep = rt.intr.error_proto;
    let ctor = rt.make_ctor("Error", 1, error_ctor, ep);
    rt.set_global_prop("Error", Value::object(ctor));
    let n = rt.new_str("Error");
    rt.put_str(ep, "name", n, WC);
    let empty = Value::string(rt.names.empty);
    rt.put_str(ep, "message", empty, WC);
    rt.define_method(ep, "toString", 0, to_string);
    let natives: [(&str, ObjRef, crate::vm::interp::NativeFn); 6] = [
        ("TypeError", rt.intr.type_error_proto, type_error),
        ("RangeError", rt.intr.range_error_proto, range_error),
        (
            "ReferenceError",
            rt.intr.reference_error_proto,
            reference_error,
        ),
        ("SyntaxError", rt.intr.syntax_error_proto, syntax_error),
        ("EvalError", rt.intr.eval_error_proto, eval_error),
        ("URIError", rt.intr.uri_error_proto, uri_error),
    ];
    for (name, proto, f) in natives {
        let c = rt.make_ctor(name, 1, f, proto);
        if let Some(o) = rt.heap.obj_mut(c) {
            o.proto = Some(ctor);
        }
        let nv = rt.new_str(name);
        rt.put_str(proto, "name", nv, WC);
        rt.put_str(proto, "message", empty, WC);
        rt.set_global_prop(name, Value::object(c));
    }
    let ap = rt.intr.aggregate_error_proto;
    let c = rt.make_ctor("AggregateError", 2, aggregate_error, ap);
    if let Some(o) = rt.heap.obj_mut(c) {
        o.proto = Some(ctor);
    }
    let nv = rt.new_str("AggregateError");
    rt.put_str(ap, "name", nv, WC);
    rt.put_str(ap, "message", empty, WC);
    rt.set_global_prop("AggregateError", Value::object(c));
}

impl Runtime {
    /// A new `AggregateError` with `errors` (used by `Promise.any`).
    pub(crate) fn new_aggregate_error(&mut self, errors: Vec<Value>, msg: &str) -> Value {
        let ap = self.intr.aggregate_error_proto;
        let o = self.alloc_obj(Some(ap), ObjClass::Error);
        let m = self.new_str(msg);
        let mk = PropKey::Str(self.names.message);
        self.put(o, mk, m, WC);
        let arr = self.new_array(errors);
        self.put_str(o, "errors", Value::object(arr), WC);
        Value::object(o)
    }
}

fn make(rt: &mut Runtime, ci: &CallInfo, fallback: ObjRef) -> JsResult<ObjRef> {
    make_at(rt, ci, fallback, 0)
}

/// The shared constructor steps; the message is argument `at`, the options `at + 1`.
fn make_at(rt: &mut Runtime, ci: &CallInfo, fallback: ObjRef, at: usize) -> JsResult<ObjRef> {
    let nt = if ci.new_target.is_undefined() {
        Value::object(ci.callee)
    } else {
        ci.new_target
    };
    let proto = rt.proto_from_ctor(nt, fallback)?;
    let o = rt.alloc_obj(Some(proto), ObjClass::Error);
    let msg = rt.arg(ci, at);
    if !msg.is_undefined() {
        let s = rt.to_string(msg)?;
        let k = PropKey::Str(rt.names.message);
        rt.put(o, k, Value::string(s), WC);
    }
    // InstallErrorCause.
    if let Some(opts) = rt.arg(ci, at + 1).as_object() {
        let ck = rt.key("cause");
        if rt.has_property(opts, ck)? {
            let cause = rt.get(opts, ck)?;
            rt.put(o, ck, cause, WC);
        }
    }
    Ok(o)
}

fn aggregate_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.aggregate_error_proto;
    let o = make_at(rt, ci, p, 1)?;
    let src = rt.arg(ci, 0);
    let (it, next) = rt.get_iterator(src)?;
    let mut errors = Vec::new();
    while let Some(v) = rt.iterator_step(it, next)? {
        // Rooted in this native scope while later steps run.
        errors.push(rt.root(v));
        rt.check_native_tick()?;
    }
    let arr = rt.new_array(errors);
    rt.put_str(o, "errors", Value::object(arr), WC);
    Ok(Value::object(o))
}

fn error_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.error_proto;
    make(rt, ci, p).map(Value::object)
}

fn type_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.type_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn range_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.range_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn reference_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.reference_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn syntax_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.syntax_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn eval_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.eval_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn uri_error(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.intr.uri_error_proto;
    make(rt, ci, p).map(Value::object)
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("Error.prototype.toString called on non-object"));
    };
    let nk = PropKey::Str(rt.names.name);
    let mk = PropKey::Str(rt.names.message);
    let n = rt.get(o, nk)?;
    let name = if n.is_undefined() {
        "Error".encode_utf16().collect()
    } else {
        rt.to_units(n)?
    };
    let m = rt.get(o, mk)?;
    let msg = if m.is_undefined() {
        Vec::new()
    } else {
        rt.to_units(m)?
    };
    let out = if name.is_empty() {
        msg
    } else if msg.is_empty() {
        name
    } else {
        let mut v = name;
        v.extend_from_slice(&[u16::from(b':'), u16::from(b' ')]);
        v.extend_from_slice(&msg);
        v
    };
    Ok(Value::string(rt.new_string_units(out)))
}
