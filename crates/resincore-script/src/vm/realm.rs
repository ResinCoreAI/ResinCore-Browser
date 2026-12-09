//! Realm creation (phase-4 design §8): intrinsic prototypes first, then each builtin group
//! installs its constructor and methods, then the global object's properties.

use super::builtins;
use super::heap::{CONFIGURABLE, Native, ObjClass, Object, PropKey};
use super::runtime::Runtime;
use super::value::{ObjRef, Value};

fn raw(rt: &mut Runtime, proto: Option<ObjRef>, class: ObjClass) -> ObjRef {
    rt.heap.alloc_object(Object::new(proto, class))
}

/// Build the realm of a fresh runtime.
pub(crate) fn init(rt: &mut Runtime) {
    let op = raw(rt, None, ObjClass::Ordinary);
    rt.intr.object_proto = op;
    let fp = raw(
        rt,
        Some(op),
        ObjClass::Native(Native {
            f: builtins::function::proto_noop,
            ctor: false,
            data: Value::UNDEFINED,
        }),
    );
    rt.intr.function_proto = fp;
    let lk = PropKey::Str(rt.names.length);
    let nk = PropKey::Str(rt.names.name);
    let empty = Value::string(rt.names.empty);
    rt.put(fp, lk, Value::number(0.0), CONFIGURABLE);
    rt.put(fp, nk, empty, CONFIGURABLE);
    rt.intr.array_proto = raw(
        rt,
        Some(op),
        ObjClass::Array {
            dense: Vec::new(),
            length: 0,
            length_writable: true,
        },
    );
    let e = rt.names.empty;
    rt.intr.string_proto = raw(rt, Some(op), ObjClass::String(e));
    rt.intr.number_proto = raw(rt, Some(op), ObjClass::Number(0.0));
    rt.intr.boolean_proto = raw(rt, Some(op), ObjClass::Boolean(false));
    rt.intr.symbol_proto = raw(rt, Some(op), ObjClass::Ordinary);
    let ep = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.error_proto = ep;
    rt.intr.type_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.range_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.reference_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.syntax_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.eval_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.uri_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    rt.intr.aggregate_error_proto = raw(rt, Some(ep), ObjClass::Ordinary);
    let ip = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.iterator_proto = ip;
    rt.intr.array_iter_proto = raw(rt, Some(ip), ObjClass::Ordinary);
    rt.intr.string_iter_proto = raw(rt, Some(ip), ObjClass::Ordinary);
    rt.intr.regexp_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.date_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.global = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.generator_function_proto = raw(rt, Some(fp), ObjClass::Ordinary);
    rt.intr.async_function_proto = raw(rt, Some(fp), ObjClass::Ordinary);
    rt.intr.async_generator_function_proto = raw(rt, Some(fp), ObjClass::Ordinary);
    rt.intr.generator_proto = raw(rt, Some(ip), ObjClass::Ordinary);
    let aip = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.async_iterator_proto = aip;
    rt.intr.async_generator_proto = raw(rt, Some(aip), ObjClass::Ordinary);
    rt.intr.async_from_sync_iter_proto = raw(rt, Some(aip), ObjClass::Ordinary);
    rt.intr.promise_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.map_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.set_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.weakmap_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.weakset_proto = raw(rt, Some(op), ObjClass::Ordinary);
    rt.intr.map_iter_proto = raw(rt, Some(ip), ObjClass::Ordinary);
    rt.intr.set_iter_proto = raw(rt, Some(ip), ObjClass::Ordinary);

    builtins::function::init(rt);
    builtins::object::init(rt);
    builtins::error::init(rt);
    builtins::iterator::init(rt);
    builtins::array::init(rt);
    builtins::string::init(rt);
    builtins::number::init(rt);
    builtins::boolean::init(rt);
    builtins::symbol::init(rt);
    builtins::bigint::init(rt);
    builtins::typed::init(rt);
    builtins::math::init(rt);
    builtins::json::init(rt);
    builtins::regexp::init(rt);
    builtins::date::init(rt);
    builtins::intl::init(rt);
    builtins::promise::init(rt);
    builtins::collections::init(rt);
    builtins::weakref::init(rt);
    builtins::proxy::init(rt);
    builtins::reflect::init(rt);
    super::generator::init(rt);
    builtins::global::init(rt);
    rt.scope_roots.clear();
}
