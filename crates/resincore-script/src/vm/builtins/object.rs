//! `Object` and `Object.prototype`.

use crate::vm::heap::{CONFIGURABLE, ObjClass, Prop, PropKey, Slot};
use crate::vm::interp::CallInfo;
use crate::vm::object::Desc;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let c = rt.make_ctor("Object", 1, object_ctor, op);
    rt.intr.object_ctor = c;
    rt.set_global_prop("Object", Value::object(c));
    for (name, len, f) in [
        ("assign", 2, assign as crate::vm::interp::NativeFn),
        ("create", 2, create),
        ("defineProperty", 3, define_property),
        ("defineProperties", 2, define_properties),
        ("entries", 1, entries),
        ("freeze", 1, freeze),
        ("fromEntries", 1, from_entries),
        ("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
        ("getOwnPropertyDescriptors", 1, get_own_property_descriptors),
        ("getOwnPropertyNames", 1, get_own_property_names),
        ("getOwnPropertySymbols", 1, get_own_property_symbols),
        ("getPrototypeOf", 1, get_prototype_of),
        ("hasOwn", 2, has_own),
        ("is", 2, is),
        ("isExtensible", 1, is_extensible),
        ("isFrozen", 1, is_frozen),
        ("isSealed", 1, is_sealed),
        ("keys", 1, keys),
        ("preventExtensions", 1, prevent_extensions),
        ("seal", 1, seal),
        ("setPrototypeOf", 2, set_prototype_of),
        ("values", 1, values),
    ] {
        rt.define_method(c, name, len, f);
    }
    for (name, len, f) in [
        (
            "hasOwnProperty",
            1,
            has_own_property as crate::vm::interp::NativeFn,
        ),
        ("isPrototypeOf", 1, is_prototype_of),
        ("propertyIsEnumerable", 1, property_is_enumerable),
        ("toLocaleString", 0, to_locale_string),
        ("toString", 0, to_string),
        ("valueOf", 0, value_of),
        ("__defineGetter__", 2, define_getter),
        ("__defineSetter__", 2, define_setter),
        ("__lookupGetter__", 1, lookup_getter),
        ("__lookupSetter__", 1, lookup_setter),
    ] {
        rt.define_method(op, name, len, f);
    }
    let g = rt.native_fn("get __proto__", 0, proto_get, false);
    let s = rt.native_fn("set __proto__", 1, proto_set, false);
    let pk = PropKey::Str(rt.names.proto);
    if let Some(o) = rt.heap.obj_mut(op) {
        o.props.set(
            pk,
            Prop {
                slot: Slot::Accessor(Value::object(g), Value::object(s)),
                flags: CONFIGURABLE,
            },
        );
    }
}

fn object_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !ci.new_target.is_undefined() && ci.new_target != Value::object(ci.callee) {
        let op = rt.intr.object_proto;
        let p = rt.proto_from_ctor(ci.new_target, op)?;
        return Ok(Value::object(rt.alloc_obj(Some(p), ObjClass::Ordinary)));
    }
    let v = rt.arg(ci, 0);
    if v.is_nullish() {
        return Ok(Value::object(rt.new_object()));
    }
    Ok(Value::object(rt.to_object(v)?))
}

fn assign(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let t = rt.arg(ci, 0);
    let to = rt.to_object(t)?;
    for i in 1..ci.argc {
        let src = rt.arg(ci, i);
        if src.is_nullish() {
            continue;
        }
        let from = rt.to_object(src)?;
        for k in rt.own_keys(from)? {
            if let Some(p) = rt.get_own_property(from, k)? {
                if p.enumerable() {
                    let v = rt.get(from, k)?;
                    rt.set(to, k, v, true)?;
                }
            }
        }
    }
    Ok(Value::object(to))
}

fn create(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = rt.arg(ci, 0);
    if !(p.is_object() || p == Value::NULL) {
        return Err(rt.type_error("Object prototype may only be an Object or null"));
    }
    let o = rt.alloc_obj(p.as_object(), ObjClass::Ordinary);
    let props = rt.arg(ci, 1);
    if !props.is_undefined() {
        define_properties_from(rt, o, props)?;
    }
    Ok(Value::object(o))
}

fn define_property(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.arg(ci, 0);
    let Some(obj) = o.as_object() else {
        return Err(rt.type_error("Object.defineProperty called on non-object"));
    };
    let k = rt.arg(ci, 1);
    let key = rt.to_property_key(k)?;
    let d = rt.arg(ci, 2);
    let desc = rt.to_property_descriptor(d)?;
    rt.define_or_throw(obj, key, desc)?;
    Ok(o)
}

fn define_properties_from(rt: &mut Runtime, o: ObjRef, props: Value) -> JsResult<()> {
    let p = rt.to_object(props)?;
    let mut descs: Vec<(PropKey, Desc)> = Vec::new();
    for k in rt.own_keys(p)? {
        if let Some(pr) = rt.get_own_property(p, k)? {
            if pr.enumerable() {
                let dv = rt.get(p, k)?;
                rt.root(dv);
                let d = rt.to_property_descriptor(dv)?;
                descs.push((k, d));
            }
        }
    }
    for (k, d) in descs {
        rt.define_or_throw(o, k, d)?;
    }
    Ok(())
}

fn define_properties(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.arg(ci, 0);
    let Some(obj) = o.as_object() else {
        return Err(rt.type_error("Object.defineProperties called on non-object"));
    };
    let props = rt.arg(ci, 1);
    define_properties_from(rt, obj, props)?;
    Ok(o)
}

/// `EnumerableOwnPropertyNames(O, kind)`: 0 keys, 1 values, 2 entries.
pub(crate) fn enumerable_own(rt: &mut Runtime, o: ObjRef, kind: u8) -> JsResult<Vec<Value>> {
    let mut out = Vec::new();
    for k in rt.own_keys(o)? {
        if matches!(k, PropKey::Sym(_)) {
            continue;
        }
        let Some(p) = rt.get_own_property(o, k)? else {
            continue;
        };
        if !p.enumerable() {
            continue;
        }
        let kv = rt.key_to_value(k);
        rt.root(kv);
        match kind {
            0 => out.push(kv),
            1 => {
                let v = rt.get(o, k)?;
                rt.root(v);
                out.push(v);
            }
            _ => {
                let v = rt.get(o, k)?;
                let e = rt.new_array(vec![kv, v]);
                out.push(Value::object(e));
            }
        }
    }
    Ok(out)
}

fn keys(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let list = enumerable_own(rt, o, 0)?;
    Ok(Value::object(rt.new_array(list)))
}

fn values(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let list = enumerable_own(rt, o, 1)?;
    Ok(Value::object(rt.new_array(list)))
}

fn entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let list = enumerable_own(rt, o, 2)?;
    Ok(Value::object(rt.new_array(list)))
}

fn integrity(rt: &mut Runtime, ci: &CallInfo, frozen: bool) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    if let Some(o) = v.as_object() {
        if !rt.set_integrity_level(o, frozen)? {
            return Err(rt.type_error("Cannot change the integrity level of the object"));
        }
    }
    Ok(v)
}

fn freeze(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    integrity(rt, ci, true)
}

fn seal(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    integrity(rt, ci, false)
}

fn is_frozen(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(match v.as_object() {
        Some(o) => rt.test_integrity_level(o, true)?,
        None => true,
    }))
}

fn is_sealed(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(match v.as_object() {
        Some(o) => rt.test_integrity_level(o, false)?,
        None => true,
    }))
}

fn from_entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let it = rt.arg(ci, 0);
    if it.is_nullish() {
        return Err(rt.type_error("Object.fromEntries requires an iterable"));
    }
    let o = rt.new_object();
    let (iter, next) = rt.get_iterator(it)?;
    while let Some(e) = rt.iterator_step(iter, next)? {
        let r = (|| -> JsResult<()> {
            let Some(eo) = e.as_object() else {
                return Err(rt.type_error("Iterator value is not an entry object"));
            };
            let k = rt.get(eo, PropKey::Index(0))?;
            let v = rt.get(eo, PropKey::Index(1))?;
            let key = rt.to_property_key(k)?;
            rt.create_data_property_or_throw(o, key, v)?;
            Ok(())
        })();
        if let Err(e) = r {
            rt.iterator_close_quiet(iter)?;
            return Err(e);
        }
        rt.check_native_tick()?;
    }
    Ok(Value::object(o))
}

fn get_own_property_descriptor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let k = rt.arg(ci, 1);
    let key = rt.to_property_key(k)?;
    let p = rt.get_own_property(o, key)?;
    Ok(rt.property_descriptor_object(p))
}

fn get_own_property_descriptors(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let out = rt.new_object();
    for k in rt.own_keys(o)? {
        let p = rt.get_own_property(o, k)?;
        if p.is_some() {
            let d = rt.property_descriptor_object(p);
            rt.create_data_property_or_throw(out, k, d)?;
        }
    }
    Ok(Value::object(out))
}

fn own_names(rt: &mut Runtime, ci: &CallInfo, symbols: bool) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let mut list = Vec::new();
    for k in rt.own_keys(o)? {
        if matches!(k, PropKey::Sym(_)) == symbols {
            let kv = rt.key_to_value(k);
            rt.root(kv);
            list.push(kv);
        }
    }
    Ok(Value::object(rt.new_array(list)))
}

fn get_own_property_names(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    own_names(rt, ci, false)
}

fn get_own_property_symbols(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    own_names(rt, ci, true)
}

fn get_prototype_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    Ok(rt
        .get_prototype_of(o)?
        .map(Value::object)
        .unwrap_or(Value::NULL))
}

fn set_prototype_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    if v.is_nullish() {
        return Err(rt.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    let p = rt.arg(ci, 1);
    if !(p.is_object() || p == Value::NULL) {
        return Err(rt.type_error("Object prototype may only be an Object or null"));
    }
    if let Some(o) = v.as_object() {
        if !rt.set_prototype_of(o, p.as_object())? {
            return Err(rt.type_error("Cannot set the prototype of this object"));
        }
    }
    Ok(v)
}

fn is(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let a = rt.arg(ci, 0);
    let b = rt.arg(ci, 1);
    Ok(Value::bool(rt.same_value(a, b)))
}

fn is_extensible(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(match v.as_object() {
        Some(o) => rt.is_extensible(o)?,
        None => false,
    }))
}

fn prevent_extensions(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    if let Some(o) = v.as_object() {
        if !rt.prevent_extensions(o)? {
            return Err(rt.type_error("Cannot prevent extensions"));
        }
    }
    Ok(v)
}

fn has_own_property(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let k = rt.arg(ci, 0);
    let key = rt.to_property_key(k)?;
    let o = rt.this_obj(ci)?;
    Ok(Value::bool(rt.has_own_property(o, key)?))
}

/// `Object.hasOwn(o, key)`.
fn has_own(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let o = rt.to_object(v)?;
    let k = rt.arg(ci, 1);
    let key = rt.to_property_key(k)?;
    Ok(Value::bool(rt.has_own_property(o, key)?))
}

fn is_prototype_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let Some(mut cur) = v.as_object() else {
        return Ok(Value::FALSE);
    };
    let o = rt.this_obj(ci)?;
    for _ in 0..1_000_000 {
        match rt.get_prototype_of(cur)? {
            Some(p) if p == o => return Ok(Value::TRUE),
            Some(p) => cur = p,
            None => return Ok(Value::FALSE),
        }
    }
    Ok(Value::FALSE)
}

fn property_is_enumerable(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let k = rt.arg(ci, 0);
    let key = rt.to_property_key(k)?;
    let o = rt.this_obj(ci)?;
    Ok(Value::bool(
        rt.get_own_property(o, key)?.is_some_and(|p| p.enumerable()),
    ))
}

fn to_locale_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let k = PropKey::Str(rt.names.to_string);
    let f = rt.get_v(ci.this, k)?;
    rt.call(f, ci.this, &[])
}

/// `Object.prototype.toString`.
pub(crate) fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let tag = match ci.this.kind() {
        Kind::Undefined => return Ok(rt.new_str("[object Undefined]")),
        Kind::Null => return Ok(rt.new_str("[object Null]")),
        _ => {
            let o = rt.to_object(ci.this)?;
            let builtin = if rt.is_array_checked(Value::object(o))? {
                "Array"
            } else {
                match rt.heap.obj(o).map(|x| &x.class) {
                    Some(ObjClass::Arguments { .. }) => "Arguments",
                    Some(
                        ObjClass::Closure(_)
                        | ObjClass::Native(_)
                        | ObjClass::Bound { .. }
                        | ObjClass::Proxy { callable: true, .. },
                    ) => "Function",
                    Some(ObjClass::Error) => "Error",
                    Some(ObjClass::Boolean(_)) => "Boolean",
                    Some(ObjClass::Number(_)) => "Number",
                    Some(ObjClass::String(_)) => "String",
                    Some(ObjClass::RegExp { .. }) => "RegExp",
                    Some(ObjClass::Date(_)) => "Date",
                    _ => "Object",
                }
            };
            let tk = PropKey::Sym(rt.names.sym_to_string_tag);
            let t = rt.get(o, tk)?;
            match t.as_string() {
                Some(s) => rt.rust_string(s),
                None => builtin.to_string(),
            }
        }
    };
    Ok(rt.new_str(&format!("[object {tag}]")))
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::object(rt.this_obj(ci)?))
}

fn proto_get(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    Ok(rt
        .get_prototype_of(o)?
        .map(Value::object)
        .unwrap_or(Value::NULL))
}

fn proto_set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("Object.prototype.__proto__ called on null or undefined"));
    }
    let p = rt.arg(ci, 0);
    if !(p.is_object() || p == Value::NULL) {
        return Ok(Value::UNDEFINED);
    }
    if let Some(o) = ci.this.as_object() {
        if !rt.set_prototype_of(o, p.as_object())? {
            return Err(rt.type_error("Cyclic __proto__ value"));
        }
    }
    Ok(Value::UNDEFINED)
}

fn define_accessor(rt: &mut Runtime, ci: &CallInfo, setter: bool) -> JsResult<Value> {
    let o = rt.this_obj(ci)?;
    let f = rt.arg(ci, 1);
    if !rt.is_callable(f) {
        return Err(rt.type_error("accessor is not a function"));
    }
    let k = rt.arg(ci, 0);
    let key = rt.to_property_key(k)?;
    let d = Desc {
        get: if setter { None } else { Some(f) },
        set: if setter { Some(f) } else { None },
        enumerable: Some(true),
        configurable: Some(true),
        ..Desc::default()
    };
    rt.define_or_throw(o, key, d)?;
    Ok(Value::UNDEFINED)
}

fn define_getter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    define_accessor(rt, ci, false)
}

fn define_setter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    define_accessor(rt, ci, true)
}

fn lookup_accessor(rt: &mut Runtime, ci: &CallInfo, setter: bool) -> JsResult<Value> {
    let mut o = rt.this_obj(ci)?;
    let k = rt.arg(ci, 0);
    let key = rt.to_property_key(k)?;
    for _ in 0..1_000_000 {
        if let Some(p) = rt.get_own_property(o, key)? {
            return Ok(match p.slot {
                Slot::Accessor(g, s) => {
                    if setter {
                        s
                    } else {
                        g
                    }
                }
                Slot::Data(_) => Value::UNDEFINED,
            });
        }
        match rt.get_prototype_of(o)? {
            Some(p) => o = p,
            None => break,
        }
    }
    Ok(Value::UNDEFINED)
}

fn lookup_getter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    lookup_accessor(rt, ci, false)
}

fn lookup_setter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    lookup_accessor(rt, ci, true)
}
