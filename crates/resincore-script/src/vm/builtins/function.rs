//! `Function` and `Function.prototype`.

use crate::vm::bytecode::Flavor;
use crate::vm::heap::{CONFIGURABLE, ObjClass, Prop, PropKey, Slot};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::Value;

/// `Function.prototype` itself: accepts any arguments and returns undefined.
pub(crate) fn proto_noop(_rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::UNDEFINED)
}

fn throw_type_error(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Err(rt.type_error(
        "'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them",
    ))
}

pub(crate) fn init(rt: &mut Runtime) {
    let fp = rt.intr.function_proto;
    let ctor = rt.make_ctor("Function", 1, function_ctor, fp);
    rt.intr.function_ctor = ctor;
    rt.set_global_prop("Function", Value::object(ctor));
    rt.define_method(fp, "call", 1, call);
    rt.define_method(fp, "apply", 2, apply);
    rt.define_method(fp, "bind", 1, bind);
    rt.define_method(fp, "toString", 0, to_string);
    let hi = rt.names.sym_has_instance;
    let f = rt.native_fn("[Symbol.hasInstance]", 1, has_instance, false);
    rt.put(fp, PropKey::Sym(hi), Value::object(f), 0);
    let tte = rt.native_fn("", 0, throw_type_error, false);
    let own: Vec<(PropKey, Prop)> = rt
        .heap
        .obj(tte)
        .map(|o| o.props.entries().to_vec())
        .unwrap_or_default();
    for (k, mut p) in own {
        p.flags = 0;
        rt.heap.prop_set(tte, k, p);
    }
    if let Some(o) = rt.heap.obj_mut(tte) {
        o.extensible = false;
    }
    rt.intr.throw_type_error = tte;
    // `caller` and `arguments` poison pills on Function.prototype.
    let t = Value::object(tte);
    for name in ["caller", "arguments"] {
        let k = rt.key(name);
        rt.heap.prop_set(
            fp,
            k,
            Prop {
                slot: Slot::Accessor(t, t),
                flags: CONFIGURABLE,
            },
        );
    }
}

fn function_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    dynamic_function(rt, ci, Flavor::Normal)
}

/// `CreateDynamicFunction` for `Function`, `GeneratorFunction`, `AsyncFunction` and
/// `AsyncGeneratorFunction`.
pub(crate) fn dynamic_function(rt: &mut Runtime, ci: &CallInfo, flavor: Flavor) -> JsResult<Value> {
    let n = ci.argc;
    let mut params = String::new();
    for i in 0..n.saturating_sub(1) {
        if i > 0 {
            params.push(',');
        }
        let v = rt.arg(ci, i);
        let s = rt.to_string(v)?;
        params.push_str(&rt.rust_string(s));
    }
    let body = if n > 0 {
        let v = rt.arg(ci, n - 1);
        let s = rt.to_string(v)?;
        rt.rust_string(s)
    } else {
        String::new()
    };
    let f = rt.create_dynamic_function(&params, &body, flavor)?;
    let (fallback, own_ctor) = match flavor {
        Flavor::Normal => (rt.intr.function_proto, rt.intr.function_ctor),
        Flavor::Generator => (rt.intr.generator_function_proto, ci.callee),
        Flavor::Async => (rt.intr.async_function_proto, ci.callee),
        Flavor::AsyncGenerator => (rt.intr.async_generator_function_proto, ci.callee),
    };
    // A subclass new.target supplies the prototype.
    if let (Some(nt), Some(fo)) = (ci.new_target.as_object(), f.as_object()) {
        if nt != own_ctor {
            let p = rt.proto_from_ctor(Value::object(nt), fallback)?;
            rt.set_prototype_of(fo, Some(p))?;
        }
    }
    Ok(f)
}

fn call(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !rt.is_callable(ci.this) {
        return Err(rt.type_error("Function.prototype.call called on non-function"));
    }
    let this = rt.arg(ci, 0);
    let args: Vec<Value> = if ci.argc > 1 {
        rt.args_vec(ci)[1..].to_vec()
    } else {
        Vec::new()
    };
    rt.call(ci.this, this, &args)
}

fn apply(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !rt.is_callable(ci.this) {
        return Err(rt.type_error("Function.prototype.apply was called on non-function"));
    }
    let this = rt.arg(ci, 0);
    let a = rt.arg(ci, 1);
    let args = if a.is_nullish() {
        Vec::new()
    } else {
        rt.list_from_array_like(a)?
    };
    rt.call(ci.this, this, &args)
}

fn bind(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(target) = ci.this.as_object().filter(|_| rt.is_callable(ci.this)) else {
        return Err(rt.type_error("Bind must be called on a function"));
    };
    let this = rt.arg(ci, 0);
    let args: Box<[Value]> = if ci.argc > 1 {
        rt.args_vec(ci)[1..].to_vec().into_boxed_slice()
    } else {
        Box::new([])
    };
    let nargs = args.len() as f64;
    let proto = rt.get_prototype_of(target)?;
    let b = rt.alloc_obj(proto, ObjClass::Bound { target, this, args });
    // length
    let lk = PropKey::Str(rt.names.length);
    let mut len = 0.0;
    if rt.has_own_property(target, lk)? {
        let l = rt.get(target, lk)?;
        if let Some(n) = l.as_number() {
            if n == f64::INFINITY {
                len = f64::INFINITY;
            } else if n.is_finite() {
                len = (crate::vm::ops::integer_or_infinity(n) - nargs).max(0.0);
            }
        }
    }
    rt.put(b, lk, Value::number(len), CONFIGURABLE);
    let nk = PropKey::Str(rt.names.name);
    let n = rt.get(target, nk)?;
    let mut units: Vec<u16> = "bound ".encode_utf16().collect();
    if let Some(s) = n.as_string() {
        units.extend_from_slice(rt.heap.str_units(s));
    }
    let s = rt.new_string_units(units);
    rt.put(b, nk, Value::string(s), CONFIGURABLE);
    Ok(Value::object(b))
}

/// Source text of a function, or a `[native code]` description.
pub(crate) fn function_source(rt: &mut Runtime, f: Value) -> Option<String> {
    let o = f.as_object()?;
    let obj = rt.heap.obj(o)?;
    match &obj.class {
        ObjClass::Closure(c) => {
            let code = rt.heap.code(c.code)?;
            if let Some((src, s, e)) = &code.source {
                if let Some(text) = src.get(*s as usize..*e as usize) {
                    return Some(text.to_string());
                }
            }
            let name = code
                .name
                .as_string()
                .map(|s| rt.rust_string(s))
                .unwrap_or_default();
            Some(format!("function {name}() {{ [native code] }}"))
        }
        ObjClass::Native(_) | ObjClass::Bound { .. } => {
            let nk = PropKey::Str(rt.names.name);
            let name = rt
                .get_raw_data(o, nk)
                .and_then(Value::as_string)
                .map(|s| rt.rust_string(s))
                .unwrap_or_default();
            Some(format!("function {name}() {{ [native code] }}"))
        }
        _ => None,
    }
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    match function_source(rt, ci.this) {
        Some(s) => Ok(rt.new_str(&s)),
        None => {
            Err(rt.type_error("Function.prototype.toString requires that 'this' be a Function"))
        }
    }
}

fn has_instance(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(rt.ordinary_has_instance(ci.this, v)?))
}
