//! `Array` and `Array.prototype` (generic algorithms over `[[Get]]`/`[[Set]]`, with dense
//! fast paths only where they are unobservable).

use crate::vm::heap::{CONFIGURABLE, IterKind, ObjClass, PropKey, WC};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

pub(crate) fn init(rt: &mut Runtime) {
    let ap = rt.intr.array_proto;
    let c = rt.make_ctor("Array", 1, array_ctor, ap);
    rt.intr.array_ctor = c;
    rt.set_global_prop("Array", Value::object(c));
    rt.define_method(c, "isArray", 1, is_array);
    rt.define_method(c, "of", 0, of);
    rt.define_method(c, "from", 1, from);
    let species = rt.names.sym_species;
    rt.define_getter(c, PropKey::Sym(species), "[Symbol.species]", species_getter);
    let methods: [(&str, u32, NativeFn); 33] = [
        ("at", 1, at),
        ("concat", 1, concat),
        ("copyWithin", 2, copy_within),
        ("entries", 0, entries),
        ("every", 1, every),
        ("fill", 1, fill),
        ("filter", 1, filter),
        ("find", 1, find),
        ("findIndex", 1, find_index),
        ("findLast", 1, find_last),
        ("findLastIndex", 1, find_last_index),
        ("flat", 0, flat),
        ("flatMap", 1, flat_map),
        ("forEach", 1, for_each),
        ("includes", 1, includes),
        ("indexOf", 1, index_of),
        ("join", 1, join),
        ("keys", 0, keys),
        ("lastIndexOf", 1, last_index_of),
        ("map", 1, map),
        ("pop", 0, pop),
        ("push", 1, push),
        ("reduce", 1, reduce),
        ("reduceRight", 1, reduce_right),
        ("reverse", 0, reverse),
        ("shift", 0, shift),
        ("slice", 2, slice),
        ("some", 1, some),
        ("sort", 1, sort),
        ("splice", 2, splice),
        ("toLocaleString", 0, to_locale_string),
        ("toString", 0, to_string),
        ("unshift", 1, unshift),
    ];
    for (name, len, f) in methods {
        rt.define_method(ap, name, len, f);
    }
    let values_fn = rt.native_fn("values", 0, values, false);
    rt.intr.array_values = values_fn;
    rt.put_str(ap, "values", Value::object(values_fn), WC);
    let si = rt.names.sym_iterator;
    rt.put(ap, PropKey::Sym(si), Value::object(values_fn), WC);
    // @@unscopables
    let u = rt.alloc_obj(None, ObjClass::Ordinary);
    for name in [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "values",
    ] {
        rt.put_str(u, name, Value::TRUE, crate::vm::heap::WEC);
    }
    let us = rt.names.sym_unscopables;
    rt.put(ap, PropKey::Sym(us), Value::object(u), CONFIGURABLE);
}

fn species_getter(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

impl Runtime {
    /// `ArrayCreate(len)`.
    pub(crate) fn array_create(&mut self, len: f64, proto: Option<ObjRef>) -> JsResult<ObjRef> {
        if len > 4_294_967_295.0 {
            return Err(self.range_error("Invalid array length"));
        }
        let p = proto.unwrap_or(self.intr.array_proto);
        let o = self.alloc_obj(
            Some(p),
            ObjClass::Array {
                dense: Vec::new(),
                length: len as u32,
                length_writable: true,
            },
        );
        Ok(o)
    }

    /// `ArraySpeciesCreate(original, len)`.
    pub(crate) fn array_species_create(&mut self, original: ObjRef, len: f64) -> JsResult<ObjRef> {
        if !self.is_array(Value::object(original)) {
            return self.array_create(len, None);
        }
        let ck = PropKey::Str(self.names.constructor);
        let mut c = self.get(original, ck)?;
        if let Some(co) = c.as_object() {
            let sk = PropKey::Sym(self.names.sym_species);
            c = self.get(co, sk)?;
            if c == Value::NULL {
                c = Value::UNDEFINED;
            }
        }
        if c.is_undefined() {
            return self.array_create(len, None);
        }
        if !self.is_constructor(c) {
            return Err(self.type_error("species is not a constructor"));
        }
        let r = self.construct(c, &[Value::number(len)], None)?;
        match r.as_object() {
            Some(o) => Ok(o),
            None => Err(self.type_error("species constructor returned a non-object")),
        }
    }

    fn set_length(&mut self, o: ObjRef, len: f64) -> JsResult<()> {
        let lk = self.len_key();
        self.set(o, lk, Value::number(len), true)
    }
}

fn array_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let nt = if ci.new_target.is_undefined() {
        Value::object(ci.callee)
    } else {
        ci.new_target
    };
    let ap = rt.intr.array_proto;
    let proto = rt.proto_from_ctor(nt, ap)?;
    if ci.argc == 1 {
        let l = rt.arg(ci, 0);
        if let Some(n) = l.as_number() {
            let u = crate::vm::ops::f64_to_int32(n) as u32;
            if u as f64 != n {
                return Err(rt.range_error("Invalid array length"));
            }
            return Ok(Value::object(rt.array_create(n, Some(proto))?));
        }
        let a = rt.array_create(0.0, Some(proto))?;
        rt.create_data_property_or_throw(a, PropKey::Index(0), l)?;
        return Ok(Value::object(a));
    }
    let items = rt.args_vec(ci);
    let a = rt.new_array(items);
    if let Some(o) = rt.heap.obj_mut(a) {
        o.proto = Some(proto);
    }
    Ok(Value::object(a))
}

fn is_array(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(rt.is_array_checked(v)?))
}

/// `new C(len)` when `this` is a constructor, else an array.
fn construct_this(rt: &mut Runtime, this: Value, len: Option<f64>) -> JsResult<ObjRef> {
    if rt.is_constructor(this) {
        let args: Vec<Value> = len.map(Value::number).into_iter().collect();
        let r = rt.construct(this, &args, None)?;
        return match r.as_object() {
            Some(o) => Ok(o),
            None => Err(rt.type_error("constructor returned a non-object")),
        };
    }
    rt.array_create(len.unwrap_or(0.0), None)
}

fn of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let n = ci.argc;
    let a = construct_this(rt, ci.this, Some(n as f64))?;
    for i in 0..n {
        let v = rt.arg(ci, i);
        rt.create_data_property_or_throw(a, PropKey::Index(i as u32), v)?;
    }
    rt.set_length(a, n as f64)?;
    Ok(Value::object(a))
}

fn from(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let items = rt.arg(ci, 0);
    let mapfn = rt.arg(ci, 1);
    let this_arg = rt.arg(ci, 2);
    let mapping = !mapfn.is_undefined();
    if mapping && !rt.is_callable(mapfn) {
        return Err(rt.type_error("Array.from: mapper is not a function"));
    }
    let ik = PropKey::Sym(rt.names.sym_iterator);
    let using = rt.get_method(items, ik)?;
    if !using.is_undefined() {
        let a = construct_this(rt, ci.this, None)?;
        let it = rt.call(using, items, &[])?;
        if !it.is_object() {
            return Err(rt.type_error("iterator is not an object"));
        }
        let nk = PropKey::Str(rt.names.next);
        let next = rt.get_v(it, nk)?;
        let mut k: u32 = 0;
        loop {
            let Some(v) = rt.iterator_step(it, next)? else {
                rt.set_length(a, k as f64)?;
                return Ok(Value::object(a));
            };
            let r = (|| -> JsResult<()> {
                let v = if mapping {
                    rt.call(mapfn, this_arg, &[v, Value::number(k as f64)])?
                } else {
                    v
                };
                rt.create_data_property_or_throw(a, PropKey::Index(k), v)
            })();
            if let Err(e) = r {
                rt.iterator_close_quiet(it)?;
                return Err(e);
            }
            k = k.saturating_add(1);
            rt.check_native_tick()?;
        }
    }
    let src = rt.to_object(items)?;
    let len = rt.length_of(src)?;
    let a = construct_this(rt, ci.this, Some(len))?;
    let mut k = 0.0;
    while k < len {
        let key = rt.index_key(k);
        let v = rt.get(src, key)?;
        let v = if mapping {
            rt.call(mapfn, this_arg, &[v, Value::number(k)])?
        } else {
            v
        };
        rt.create_data_property_or_throw(a, key, v)?;
        k += 1.0;
        rt.check_native_tick()?;
    }
    rt.set_length(a, len)?;
    Ok(Value::object(a))
}

fn is_concat_spreadable(rt: &mut Runtime, v: Value) -> JsResult<bool> {
    let Some(o) = v.as_object() else {
        return Ok(false);
    };
    let k = PropKey::Sym(rt.names.sym_is_concat_spreadable);
    let s = rt.get(o, k)?;
    if !s.is_undefined() {
        return Ok(rt.to_boolean(s));
    }
    Ok(rt.is_array(v))
}

fn concat(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let a = rt.array_species_create(o, 0.0)?;
    let mut n = 0.0f64;
    let mut items = vec![Value::object(o)];
    items.extend(rt.args_vec(ci));
    for e in items {
        if is_concat_spreadable(rt, e)? {
            let Some(eo) = e.as_object() else {
                continue;
            };
            let len = rt.length_of(eo)?;
            if n + len > MAX_SAFE {
                return Err(rt.type_error("array too long"));
            }
            let mut k = 0.0;
            while k < len {
                let key = rt.index_key(k);
                if rt.has_property(eo, key)? {
                    let v = rt.get(eo, key)?;
                    let tk = rt.index_key(n);
                    rt.create_data_property_or_throw(a, tk, v)?;
                }
                n += 1.0;
                k += 1.0;
                rt.check_native_tick()?;
            }
        } else {
            if n >= MAX_SAFE {
                return Err(rt.type_error("array too long"));
            }
            let tk = rt.index_key(n);
            rt.create_data_property_or_throw(a, tk, e)?;
            n += 1.0;
        }
    }
    rt.set_length(a, n)?;
    Ok(Value::object(a))
}

fn copy_within(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let target = rt.arg_int(ci, 0, 0.0)?;
    let start = rt.arg_int(ci, 1, 0.0)?;
    let end = rt.arg_int(ci, 2, len)?;
    let mut to = Runtime::relative(target, len);
    let mut from = Runtime::relative(start, len);
    let fin = Runtime::relative(end, len);
    let mut count = (fin - from).min(len - to);
    let dir = if from < to && to < from + count {
        from += count - 1.0;
        to += count - 1.0;
        -1.0
    } else {
        1.0
    };
    while count > 0.0 {
        let fk = rt.index_key(from);
        let tk = rt.index_key(to);
        if rt.has_property(o, fk)? {
            let v = rt.get(o, fk)?;
            rt.set(o, tk, v, true)?;
        } else if !rt.delete(o, tk)? {
            return Err(rt.type_error("Cannot delete property"));
        }
        from += dir;
        to += dir;
        count -= 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::object(o))
}

fn entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    Ok(rt.create_array_iterator(Value::object(o), IterKind::Entries))
}

fn keys(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    Ok(rt.create_array_iterator(Value::object(o), IterKind::Keys))
}

fn values(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    Ok(rt.create_array_iterator(Value::object(o), IterKind::Values))
}

/// Shared loop of `every`/`some`/`forEach`/`map`/`filter`/`find`/`findIndex`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Iter {
    Every,
    Some,
    ForEach,
    Map,
    Filter,
    Find,
    FindIndex,
}

fn iterate(rt: &mut Runtime, ci: &CallInfo, kind: Iter) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let f = rt.callable_arg(ci, 0)?;
    let this_arg = rt.arg(ci, 1);
    let out = match kind {
        Iter::Map => Some(rt.array_species_create(o, len)?),
        Iter::Filter => Some(rt.array_species_create(o, 0.0)?),
        _ => None,
    };
    let mut to = 0.0;
    let mut k = 0.0;
    while k < len {
        let key = rt.index_key(k);
        let visit = matches!(kind, Iter::Find | Iter::FindIndex) || rt.has_property(o, key)?;
        if visit {
            let v = rt.get(o, key)?;
            let r = rt.call(f, this_arg, &[v, Value::number(k), Value::object(o)])?;
            match kind {
                Iter::Every => {
                    if !rt.to_boolean(r) {
                        return Ok(Value::FALSE);
                    }
                }
                Iter::Some => {
                    if rt.to_boolean(r) {
                        return Ok(Value::TRUE);
                    }
                }
                Iter::Find => {
                    if rt.to_boolean(r) {
                        return Ok(v);
                    }
                }
                Iter::FindIndex => {
                    if rt.to_boolean(r) {
                        return Ok(Value::number(k));
                    }
                }
                Iter::Map => {
                    if let Some(a) = out {
                        rt.create_data_property_or_throw(a, key, r)?;
                    }
                }
                Iter::Filter => {
                    if rt.to_boolean(r) {
                        if let Some(a) = out {
                            let tk = rt.index_key(to);
                            rt.create_data_property_or_throw(a, tk, v)?;
                        }
                        to += 1.0;
                    }
                }
                Iter::ForEach => {}
            }
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(match kind {
        Iter::Every => Value::TRUE,
        Iter::Some => Value::FALSE,
        Iter::FindIndex => Value::number(-1.0),
        Iter::Map | Iter::Filter => out.map(Value::object).unwrap_or(Value::UNDEFINED),
        _ => Value::UNDEFINED,
    })
}

fn every(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::Every)
}
fn some(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::Some)
}
fn for_each(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::ForEach)
}
fn map(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::Map)
}
fn filter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::Filter)
}
fn find(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::Find)
}
fn find_index(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iterate(rt, ci, Iter::FindIndex)
}

/// `findLast` (`index` false) / `findLastIndex`.
fn find_last_impl(rt: &mut Runtime, ci: &CallInfo, index: bool) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let f = rt.callable_arg(ci, 0)?;
    let this_arg = rt.arg(ci, 1);
    let mut k = len - 1.0;
    while k >= 0.0 {
        let key = rt.index_key(k);
        let v = rt.get(o, key)?;
        let r = rt.call(f, this_arg, &[v, Value::number(k), Value::object(o)])?;
        if rt.to_boolean(r) {
            return Ok(if index { Value::number(k) } else { v });
        }
        k -= 1.0;
        rt.check_native_tick()?;
    }
    Ok(if index {
        Value::number(-1.0)
    } else {
        Value::UNDEFINED
    })
}

fn find_last(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    find_last_impl(rt, ci, false)
}

fn find_last_index(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    find_last_impl(rt, ci, true)
}

/// `Array.prototype.at`.
fn at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let rel = rt.arg_int(ci, 0, 0.0)?;
    let k = if rel >= 0.0 { rel } else { len + rel };
    if k < 0.0 || k >= len {
        return Ok(Value::UNDEFINED);
    }
    let key = rt.index_key(k);
    rt.get(o, key)
}

fn fill(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let v = rt.arg(ci, 0);
    let start = rt.arg_int(ci, 1, 0.0)?;
    let end = rt.arg_int(ci, 2, len)?;
    let mut k = Runtime::relative(start, len);
    let fin = Runtime::relative(end, len);
    while k < fin {
        let key = rt.index_key(k);
        rt.set(o, key, v, true)?;
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::object(o))
}

#[allow(clippy::too_many_arguments)] // FlattenIntoArray's own parameter list
fn flatten(
    rt: &mut Runtime,
    target: ObjRef,
    source: ObjRef,
    source_len: f64,
    start: f64,
    depth: f64,
    mapper: Option<(Value, Value)>,
    level: u32,
) -> JsResult<f64> {
    if level > 1_000 {
        return Err(rt.range_error("Maximum call stack size exceeded"));
    }
    let mut target_index = start;
    let mut si = 0.0;
    while si < source_len {
        let key = rt.index_key(si);
        if rt.has_property(source, key)? {
            let mut el = rt.get(source, key)?;
            if let Some((f, t)) = mapper {
                el = rt.call(f, t, &[el, Value::number(si), Value::object(source)])?;
            }
            let flatten_it = depth > 0.0 && rt.is_array(el);
            if let (true, Some(eo)) = (flatten_it, el.as_object()) {
                let el_len = rt.length_of(eo)?;
                target_index = flatten(
                    rt,
                    target,
                    eo,
                    el_len,
                    target_index,
                    depth - 1.0,
                    None,
                    level + 1,
                )?;
            } else {
                if target_index >= MAX_SAFE {
                    return Err(rt.type_error("array too long"));
                }
                let tk = rt.index_key(target_index);
                rt.create_data_property_or_throw(target, tk, el)?;
                target_index += 1.0;
            }
        }
        si += 1.0;
        rt.check_native_tick()?;
    }
    Ok(target_index)
}

fn flat(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let d = rt.arg(ci, 0);
    let depth = if d.is_undefined() {
        1.0
    } else {
        let n = rt.to_integer_or_infinity(d)?;
        n.max(0.0)
    };
    let a = rt.array_species_create(o, 0.0)?;
    flatten(rt, a, o, len, 0.0, depth, None, 0)?;
    Ok(Value::object(a))
}

fn flat_map(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let f = rt.callable_arg(ci, 0)?;
    let t = rt.arg(ci, 1);
    let a = rt.array_species_create(o, 0.0)?;
    flatten(rt, a, o, len, 0.0, 1.0, Some((f, t)), 0)?;
    Ok(Value::object(a))
}

fn includes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    if len == 0.0 {
        return Ok(Value::FALSE);
    }
    let target = rt.arg(ci, 0);
    let n = rt.arg_int(ci, 1, 0.0)?;
    let mut k = if n >= 0.0 { n } else { (len + n).max(0.0) };
    while k < len {
        let key = rt.index_key(k);
        let v = rt.get(o, key)?;
        if rt.same_value_zero(v, target) {
            return Ok(Value::TRUE);
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::FALSE)
}

fn index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    if len == 0.0 {
        return Ok(Value::number(-1.0));
    }
    let target = rt.arg(ci, 0);
    let n = rt.arg_int(ci, 1, 0.0)?;
    if n == f64::INFINITY {
        return Ok(Value::number(-1.0));
    }
    let mut k = if n >= 0.0 { n } else { (len + n).max(0.0) };
    while k < len {
        let key = rt.index_key(k);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::number(k));
            }
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::number(-1.0))
}

fn last_index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    if len == 0.0 {
        return Ok(Value::number(-1.0));
    }
    let target = rt.arg(ci, 0);
    let n = if ci.argc > 1 {
        rt.arg_int(ci, 1, 0.0)?
    } else {
        len - 1.0
    };
    if n == f64::NEG_INFINITY {
        return Ok(Value::number(-1.0));
    }
    let mut k = if n >= 0.0 { n.min(len - 1.0) } else { len + n };
    while k >= 0.0 {
        let key = rt.index_key(k);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::number(k));
            }
        }
        k -= 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::number(-1.0))
}

fn join(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let sep_v = rt.arg(ci, 0);
    let sep: Vec<u16> = if sep_v.is_undefined() {
        vec![u16::from(b',')]
    } else {
        rt.to_units(sep_v)?
    };
    let mut out: Vec<u16> = Vec::new();
    let mut k = 0.0;
    while k < len {
        if k > 0.0 {
            out.extend_from_slice(&sep);
        }
        let key = rt.index_key(k);
        let v = rt.get(o, key)?;
        if !v.is_nullish() {
            let u = rt.to_units(v)?;
            out.extend_from_slice(&u);
        }
        if out.len() > crate::vm::ops::MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let jk = rt.key("join");
    let f = rt.get(o, jk)?;
    if rt.is_callable(f) {
        return rt.call(f, Value::object(o), &[]);
    }
    super::object::to_string(
        rt,
        &CallInfo {
            this: Value::object(o),
            ..*ci
        },
    )
}

fn to_locale_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let mut out: Vec<u16> = Vec::new();
    let mut k = 0.0;
    while k < len {
        if k > 0.0 {
            out.push(u16::from(b','));
        }
        let key = rt.index_key(k);
        let v = rt.get(o, key)?;
        if !v.is_nullish() {
            let lk = rt.key("toLocaleString");
            let f = rt.get_v(v, lk)?;
            let s = rt.call(f, v, &[])?;
            let u = rt.to_units(s)?;
            out.extend_from_slice(&u);
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn pop(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    if len == 0.0 {
        rt.set_length(o, 0.0)?;
        return Ok(Value::UNDEFINED);
    }
    let key = rt.index_key(len - 1.0);
    let v = rt.get(o, key)?;
    rt.root(v);
    if !rt.delete(o, key)? {
        return Err(rt.type_error("Cannot delete property"));
    }
    rt.set_length(o, len - 1.0)?;
    Ok(v)
}

fn push(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    // Fast path: a plain extensible dense array with a writable length.
    let fast = rt.heap.obj(o).is_some_and(|obj| {
        obj.extensible
            && matches!(&obj.class, ObjClass::Array { dense, length, length_writable: true }
                if dense.len() == *length as usize
                    && (*length as usize + ci.argc) < crate::vm::object::MAX_DENSE as usize)
    });
    if fast {
        let args: Vec<Value> = rt
            .stack
            .get(ci.args_at..ci.args_at + ci.argc)
            .map(<[Value]>::to_vec)
            .unwrap_or_default();
        let n = args.len();
        let mut pushed = None;
        if let Some(ObjClass::Array { dense, length, .. }) =
            rt.heap.obj_mut(o).map(|x| &mut x.class)
        {
            dense.extend_from_slice(&args);
            *length = dense.len() as u32;
            pushed = Some(*length);
        }
        if let Some(l) = pushed {
            rt.heap.charge(n * 8);
            return Ok(Value::number(l as f64));
        }
    }
    let len = rt.length_of(o)?;
    if len + ci.argc as f64 > MAX_SAFE {
        return Err(rt.type_error("array too long"));
    }
    let mut n = len;
    for i in 0..ci.argc {
        let v = rt.arg(ci, i);
        let key = rt.index_key(n);
        rt.set(o, key, v, true)?;
        n += 1.0;
    }
    rt.set_length(o, n)?;
    Ok(Value::number(n))
}

fn reduce_impl(rt: &mut Runtime, ci: &CallInfo, right: bool) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let f = rt.callable_arg(ci, 0)?;
    let mut k: f64 = if right { len - 1.0 } else { 0.0 };
    let step = if right { -1.0 } else { 1.0 };
    let in_range = |k: f64| if right { k >= 0.0 } else { k < len };
    let mut acc;
    if ci.argc >= 2 {
        acc = rt.arg(ci, 1);
    } else {
        let mut found = None;
        while in_range(k) {
            let key = rt.index_key(k);
            let has = rt.has_property(o, key)?;
            k += step;
            if has {
                found = Some(rt.get(o, key)?);
                break;
            }
            rt.check_native_tick()?;
        }
        match found {
            Some(v) => acc = v,
            None => return Err(rt.type_error("Reduce of empty array with no initial value")),
        }
    }
    while in_range(k) {
        let key = rt.index_key(k);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            rt.root(acc);
            acc = rt.call(
                f,
                Value::UNDEFINED,
                &[acc, v, Value::number(k), Value::object(o)],
            )?;
        }
        k += step;
        rt.check_native_tick()?;
    }
    Ok(acc)
}

fn reduce(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    reduce_impl(rt, ci, false)
}

fn reduce_right(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    reduce_impl(rt, ci, true)
}

fn reverse(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let middle = (len / 2.0).floor();
    let mut lower = 0.0;
    while lower != middle {
        let upper = len - lower - 1.0;
        let lk = rt.index_key(lower);
        let uk = rt.index_key(upper);
        let le = rt.has_property(o, lk)?;
        let lv = if le { rt.get(o, lk)? } else { Value::UNDEFINED };
        rt.root(lv);
        let ue = rt.has_property(o, uk)?;
        let uv = if ue { rt.get(o, uk)? } else { Value::UNDEFINED };
        rt.root(uv);
        match (le, ue) {
            (true, true) => {
                rt.set(o, lk, uv, true)?;
                rt.set(o, uk, lv, true)?;
            }
            (false, true) => {
                rt.set(o, lk, uv, true)?;
                if !rt.delete(o, uk)? {
                    return Err(rt.type_error("Cannot delete property"));
                }
            }
            (true, false) => {
                if !rt.delete(o, lk)? {
                    return Err(rt.type_error("Cannot delete property"));
                }
                rt.set(o, uk, lv, true)?;
            }
            (false, false) => {}
        }
        lower += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::object(o))
}

fn shift(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    if len == 0.0 {
        rt.set_length(o, 0.0)?;
        return Ok(Value::UNDEFINED);
    }
    let first = rt.get(o, PropKey::Index(0))?;
    rt.root(first);
    let mut k = 1.0;
    while k < len {
        let from = rt.index_key(k);
        let to = rt.index_key(k - 1.0);
        if rt.has_property(o, from)? {
            let v = rt.get(o, from)?;
            rt.set(o, to, v, true)?;
        } else if !rt.delete(o, to)? {
            return Err(rt.type_error("Cannot delete property"));
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    let last = rt.index_key(len - 1.0);
    if !rt.delete(o, last)? {
        return Err(rt.type_error("Cannot delete property"));
    }
    rt.set_length(o, len - 1.0)?;
    Ok(first)
}

fn unshift(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let n = ci.argc as f64;
    if n > 0.0 {
        if len + n > MAX_SAFE {
            return Err(rt.type_error("array too long"));
        }
        let mut k = len;
        while k > 0.0 {
            let from = rt.index_key(k - 1.0);
            let to = rt.index_key(k + n - 1.0);
            if rt.has_property(o, from)? {
                let v = rt.get(o, from)?;
                rt.set(o, to, v, true)?;
            } else if !rt.delete(o, to)? {
                return Err(rt.type_error("Cannot delete property"));
            }
            k -= 1.0;
            rt.check_native_tick()?;
        }
        for i in 0..ci.argc {
            let v = rt.arg(ci, i);
            rt.set(o, PropKey::Index(i as u32), v, true)?;
        }
    }
    rt.set_length(o, len + n)?;
    Ok(Value::number(len + n))
}

fn slice(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let start = rt.arg_int(ci, 0, 0.0)?;
    let end = rt.arg_int(ci, 1, len)?;
    let mut k = Runtime::relative(start, len);
    let fin = Runtime::relative(end, len);
    let count = (fin - k).max(0.0);
    let a = rt.array_species_create(o, count)?;
    let mut n = 0.0;
    while k < fin {
        let key = rt.index_key(k);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            let tk = rt.index_key(n);
            rt.create_data_property_or_throw(a, tk, v)?;
        }
        k += 1.0;
        n += 1.0;
        rt.check_native_tick()?;
    }
    rt.set_length(a, n)?;
    Ok(Value::object(a))
}

fn splice(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let start = rt.arg_int(ci, 0, 0.0)?;
    let actual_start = Runtime::relative(start, len);
    let item_count = ci.argc.saturating_sub(2) as f64;
    let delete_count = if ci.argc == 0 {
        0.0
    } else if ci.argc == 1 {
        len - actual_start
    } else {
        let dc = rt.arg_int(ci, 1, 0.0)?;
        dc.max(0.0).min(len - actual_start)
    };
    if len + item_count - delete_count > MAX_SAFE {
        return Err(rt.type_error("array too long"));
    }
    let a = rt.array_species_create(o, delete_count)?;
    let mut k = 0.0;
    while k < delete_count {
        let from = rt.index_key(actual_start + k);
        if rt.has_property(o, from)? {
            let v = rt.get(o, from)?;
            let tk = rt.index_key(k);
            rt.create_data_property_or_throw(a, tk, v)?;
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    rt.set_length(a, delete_count)?;
    if item_count < delete_count {
        let mut k = actual_start;
        while k < len - delete_count {
            let from = rt.index_key(k + delete_count);
            let to = rt.index_key(k + item_count);
            if rt.has_property(o, from)? {
                let v = rt.get(o, from)?;
                rt.set(o, to, v, true)?;
            } else if !rt.delete(o, to)? {
                return Err(rt.type_error("Cannot delete property"));
            }
            k += 1.0;
            rt.check_native_tick()?;
        }
        let mut k = len;
        while k > len - delete_count + item_count {
            let key = rt.index_key(k - 1.0);
            if !rt.delete(o, key)? {
                return Err(rt.type_error("Cannot delete property"));
            }
            k -= 1.0;
            rt.check_native_tick()?;
        }
    } else if item_count > delete_count {
        let mut k = len - delete_count;
        while k > actual_start {
            let from = rt.index_key(k + delete_count - 1.0);
            let to = rt.index_key(k + item_count - 1.0);
            if rt.has_property(o, from)? {
                let v = rt.get(o, from)?;
                rt.set(o, to, v, true)?;
            } else if !rt.delete(o, to)? {
                return Err(rt.type_error("Cannot delete property"));
            }
            k -= 1.0;
            rt.check_native_tick()?;
        }
    }
    for i in 0..item_count as usize {
        let v = rt.arg(ci, i + 2);
        let key = rt.index_key(actual_start + i as f64);
        rt.set(o, key, v, true)?;
    }
    rt.set_length(o, len - delete_count + item_count)?;
    Ok(Value::object(a))
}

/// `SortCompare`.
fn sort_compare(rt: &mut Runtime, cmp: Value, x: Value, y: Value) -> JsResult<bool> {
    // Returns whether y < x (so x must move after y).
    if x.is_undefined() && y.is_undefined() {
        return Ok(false);
    }
    if x.is_undefined() {
        return Ok(true);
    }
    if y.is_undefined() {
        return Ok(false);
    }
    if !cmp.is_undefined() {
        let r = rt.call(cmp, Value::UNDEFINED, &[x, y])?;
        let n = rt.to_number(r)?;
        return Ok(n > 0.0);
    }
    let xs = rt.to_units(x)?;
    let ys = rt.to_units(y)?;
    Ok(xs > ys)
}

fn sort(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let cmp = rt.arg(ci, 0);
    if !cmp.is_undefined() && !rt.is_callable(cmp) {
        return Err(rt.type_error("The comparison function must be either a function or undefined"));
    }
    let o = rt.this_obj(ci)?;
    let len = rt.length_of(o)?;
    let mut items = Vec::new();
    let mut k = 0.0;
    while k < len {
        let key = rt.index_key(k);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            rt.root(v);
            items.push(v);
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    // Stable bottom-up merge sort; the comparator may throw.
    let n = items.len();
    let mut buf = items.clone();
    let mut width = 1;
    while width < n {
        let mut i = 0;
        while i < n {
            let mid = (i + width).min(n);
            let hi = (i + 2 * width).min(n);
            let (mut a, mut b, mut t) = (i, mid, i);
            while a < mid && b < hi {
                let (xa, xb) = (items.get(a).copied(), items.get(b).copied());
                let (Some(xa), Some(xb)) = (xa, xb) else {
                    break;
                };
                if sort_compare(rt, cmp, xa, xb)? {
                    if let Some(s) = buf.get_mut(t) {
                        *s = xb;
                    }
                    b += 1;
                } else {
                    if let Some(s) = buf.get_mut(t) {
                        *s = xa;
                    }
                    a += 1;
                }
                t += 1;
                rt.check_native_tick()?;
            }
            while a < mid {
                if let (Some(s), Some(&x)) = (buf.get_mut(t), items.get(a)) {
                    *s = x;
                }
                a += 1;
                t += 1;
            }
            while b < hi {
                if let (Some(s), Some(&x)) = (buf.get_mut(t), items.get(b)) {
                    *s = x;
                }
                b += 1;
                t += 1;
            }
            i += 2 * width;
        }
        std::mem::swap(&mut items, &mut buf);
        width *= 2;
    }
    let count = items.len();
    for (i, v) in items.into_iter().enumerate() {
        let key = rt.index_key(i as f64);
        rt.set(o, key, v, true)?;
    }
    let mut k = count as f64;
    while k < len {
        let key = rt.index_key(k);
        if !rt.delete(o, key)? {
            return Err(rt.type_error("Cannot delete property"));
        }
        k += 1.0;
        rt.check_native_tick()?;
    }
    Ok(Value::object(o))
}
