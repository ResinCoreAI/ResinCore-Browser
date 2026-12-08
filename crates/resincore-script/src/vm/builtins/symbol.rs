//! `Symbol` and `Symbol.prototype`.

use crate::vm::heap::{CONFIGURABLE, ObjClass, PropKey};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, SymRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let sp = rt.intr.symbol_proto;
    let c = rt.make_ctor("Symbol", 0, symbol_ctor, sp);
    rt.set_global_prop("Symbol", Value::object(c));
    let n = &rt.names;
    let wk: [(&str, SymRef); 13] = [
        ("asyncIterator", n.sym_async_iterator),
        ("hasInstance", n.sym_has_instance),
        ("isConcatSpreadable", n.sym_is_concat_spreadable),
        ("iterator", n.sym_iterator),
        ("match", n.sym_match),
        ("matchAll", n.sym_match_all),
        ("replace", n.sym_replace),
        ("search", n.sym_search),
        ("species", n.sym_species),
        ("split", n.sym_split),
        ("toPrimitive", n.sym_to_primitive),
        ("toStringTag", n.sym_to_string_tag),
        ("unscopables", n.sym_unscopables),
    ];
    for (name, s) in wk {
        rt.put_str(c, name, Value::symbol(s), 0);
    }
    rt.define_method(c, "for", 1, symbol_for);
    rt.define_method(c, "keyFor", 1, key_for);
    rt.define_method(sp, "toString", 0, to_string);
    rt.define_method(sp, "valueOf", 0, value_of);
    let dk = rt.key("description");
    rt.define_getter(sp, dk, "description", description);
    let tp = rt.names.sym_to_primitive;
    let f = rt.define_method_sym(sp, tp, "[Symbol.toPrimitive]", 1, value_of);
    rt.put(sp, PropKey::Sym(tp), Value::object(f), CONFIGURABLE);
    let tag = rt.names.sym_to_string_tag;
    let t = rt.new_str("Symbol");
    rt.put(sp, PropKey::Sym(tag), t, CONFIGURABLE);
}

fn symbol_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !ci.new_target.is_undefined() {
        return Err(rt.type_error("Symbol is not a constructor"));
    }
    let d = rt.arg(ci, 0);
    let desc = if d.is_undefined() {
        Value::UNDEFINED
    } else {
        Value::string(rt.to_string(d)?)
    };
    Ok(Value::symbol(rt.heap.alloc_symbol(desc)))
}

fn symbol_for(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let k = rt.arg(ci, 0);
    let s = rt.to_string(k)?;
    let s = rt.heap.intern_ref(s);
    if let Some(&sym) = rt.symbol_registry.get(&s) {
        return Ok(Value::symbol(sym));
    }
    let sym = rt.heap.alloc_symbol(Value::string(s));
    rt.symbol_registry.insert(s, sym);
    Ok(Value::symbol(sym))
}

fn key_for(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(sym) = rt.arg(ci, 0).as_symbol() else {
        return Err(rt.type_error("Symbol.keyFor: argument is not a symbol"));
    };
    for (k, v) in &rt.symbol_registry {
        if *v == sym {
            return Ok(Value::string(*k));
        }
    }
    Ok(Value::UNDEFINED)
}

fn this_symbol(rt: &mut Runtime, v: Value) -> JsResult<SymRef> {
    if let Some(s) = v.as_symbol() {
        return Ok(s);
    }
    if let Kind::Object(o) = v.kind() {
        if let Some(ObjClass::Symbol(s)) = rt.heap.obj(o).map(|x| &x.class) {
            return Ok(*s);
        }
    }
    Err(rt.type_error("Symbol.prototype method called on incompatible receiver"))
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_symbol(rt, ci.this)?;
    let d = rt.display(Value::symbol(s));
    Ok(rt.new_str(&d))
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::symbol(this_symbol(rt, ci.this)?))
}

fn description(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_symbol(rt, ci.this)?;
    Ok(rt.heap.symbol_description(s))
}
