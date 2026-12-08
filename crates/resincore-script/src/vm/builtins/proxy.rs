//! `Proxy` (ECMA-262 §10.5, §28.2): the proxy exotic object's internal methods, with every
//! invariant check, and the `Proxy` constructor / `Proxy.revocable`.

use crate::vm::heap::{ObjClass, Prop, PropKey, Slot, WEC};
use crate::vm::interp::CallInfo;
use crate::vm::object::{Desc, validate_and_apply};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let fp = rt.intr.function_proto;
    let ctor = rt.native_fn("Proxy", 2, proxy_ctor, true);
    if let Some(o) = rt.heap.obj_mut(ctor) {
        o.proto = Some(fp);
    }
    rt.set_global_prop("Proxy", Value::object(ctor));
    rt.define_method(ctor, "revocable", 2, proxy_revocable);
}

fn proxy_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor Proxy requires 'new'"));
    }
    let (t, h) = (rt.arg(ci, 0), rt.arg(ci, 1));
    Ok(Value::object(rt.proxy_create(t, h)?))
}

fn proxy_revocable(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (t, h) = (rt.arg(ci, 0), rt.arg(ci, 1));
    let p = rt.proxy_create(t, h)?;
    let rec = rt.new_record(vec![Value::object(p)]);
    let revoke = rt.native_with_data("", 0, revoke_fn, Value::object(rec));
    let out = rt.new_object();
    let pk = rt.key("proxy");
    rt.put(out, pk, Value::object(p), WEC);
    let rk = rt.key("revoke");
    rt.put(out, rk, Value::object(revoke), WEC);
    Ok(Value::object(out))
}

fn revoke_fn(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    let p = rt.record_get(rec, 0);
    rt.record_set(rec, 0, Value::NULL);
    if let Some(ObjClass::Proxy {
        target, handler, ..
    }) = p
        .as_object()
        .and_then(|o| rt.heap.obj_mut(o))
        .map(|o| &mut o.class)
    {
        *target = None;
        *handler = None;
    }
    Ok(Value::UNDEFINED)
}

/// `CompletePropertyDescriptor` as a property.
fn complete(d: &Desc) -> Prop {
    validate_and_apply(None, true, d).unwrap_or(Prop::data(Value::UNDEFINED, 0))
}

fn prop_desc(p: &Prop) -> Desc {
    match p.slot {
        Slot::Data(v) => Desc {
            value: Some(v),
            writable: Some(p.writable()),
            enumerable: Some(p.enumerable()),
            configurable: Some(p.configurable()),
            ..Desc::default()
        },
        Slot::Accessor(g, s) => Desc {
            get: Some(g),
            set: Some(s),
            enumerable: Some(p.enumerable()),
            configurable: Some(p.configurable()),
            ..Desc::default()
        },
    }
}

impl Runtime {
    /// `ProxyCreate(target, handler)`.
    pub(crate) fn proxy_create(&mut self, target: Value, handler: Value) -> JsResult<ObjRef> {
        let (Some(t), Some(h)) = (target.as_object(), handler.as_object()) else {
            return Err(
                self.type_error("Cannot create proxy with a non-object as target or handler")
            );
        };
        let callable = self.is_callable(target);
        let ctor = self.is_constructor(target);
        Ok(self.alloc_obj(
            None,
            ObjClass::Proxy {
                target: Some(t),
                handler: Some(h),
                callable,
                ctor,
            },
        ))
    }

    /// The live target and handler of a proxy (TypeError once revoked).
    fn proxy_parts(&mut self, o: ObjRef) -> JsResult<(ObjRef, ObjRef)> {
        match self.heap.obj(o).map(|x| &x.class) {
            Some(ObjClass::Proxy {
                target: Some(t),
                handler: Some(h),
                ..
            }) => Ok((*t, *h)),
            _ => Err(self.type_error("Cannot perform operation on a revoked proxy")),
        }
    }

    /// Target, handler and the named trap (`undefined` when absent), within the native
    /// depth budget so that chains of proxies cannot exhaust the Rust stack.
    fn proxy_trap(&mut self, o: ObjRef, name: &str) -> JsResult<(ObjRef, ObjRef, Value)> {
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let (t, h) = self.proxy_parts(o)?;
        let k = self.key(name);
        let trap = self.get_method(Value::object(h), k)?;
        Ok((t, h, trap))
    }

    fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> JsResult<T>) -> JsResult<T> {
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        self.native_depth += 1;
        let r = f(self);
        self.native_depth -= 1;
        r
    }

    pub(crate) fn proxy_get_prototype_of(&mut self, o: ObjRef) -> JsResult<Option<ObjRef>> {
        let (t, h, trap) = self.proxy_trap(o, "getPrototypeOf")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.get_prototype_of(t));
        }
        let r = self.call(trap, Value::object(h), &[Value::object(t)])?;
        let proto = match r.as_object() {
            Some(p) => Some(p),
            None if r == Value::NULL => None,
            None => {
                return Err(self.type_error(
                    "'getPrototypeOf' on proxy: trap returned neither object nor null",
                ));
            }
        };
        if self.is_extensible(t)? {
            return Ok(proto);
        }
        if self.get_prototype_of(t)? != proto {
            return Err(self.type_error(
                "'getPrototypeOf' on proxy: proxy target is non-extensible but the trap did not return its actual prototype",
            ));
        }
        Ok(proto)
    }

    pub(crate) fn proxy_set_prototype_of(
        &mut self,
        o: ObjRef,
        proto: Option<ObjRef>,
    ) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "setPrototypeOf")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.set_prototype_of(t, proto));
        }
        let pv = proto.map_or(Value::NULL, Value::object);
        let r = self.call(trap, Value::object(h), &[Value::object(t), pv])?;
        if !self.to_boolean(r) {
            return Ok(false);
        }
        if self.is_extensible(t)? {
            return Ok(true);
        }
        if self.get_prototype_of(t)? != proto {
            return Err(self.type_error(
                "'setPrototypeOf' on proxy: trap returned truish for setting a new prototype on the non-extensible proxy target",
            ));
        }
        Ok(true)
    }

    pub(crate) fn proxy_is_extensible(&mut self, o: ObjRef) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "isExtensible")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.is_extensible(t));
        }
        let r = self.call(trap, Value::object(h), &[Value::object(t)])?;
        let b = self.to_boolean(r);
        if b != self.is_extensible(t)? {
            return Err(self.type_error(
                "'isExtensible' on proxy: trap result does not reflect extensibility of proxy target",
            ));
        }
        Ok(b)
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, o: ObjRef) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "preventExtensions")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.prevent_extensions(t));
        }
        let r = self.call(trap, Value::object(h), &[Value::object(t)])?;
        let b = self.to_boolean(r);
        if b && self.is_extensible(t)? {
            return Err(self.type_error(
                "'preventExtensions' on proxy: trap returned truish but the proxy target is extensible",
            ));
        }
        Ok(b)
    }

    pub(crate) fn proxy_get_own_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
    ) -> JsResult<Option<Prop>> {
        let (t, h, trap) = self.proxy_trap(o, "getOwnPropertyDescriptor")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.get_own_property(t, key));
        }
        let kv = self.key_to_value(key);
        let r = self.call(trap, Value::object(h), &[Value::object(t), kv])?;
        if !r.is_undefined() && r.as_object().is_none() {
            return Err(self.type_error(
                "'getOwnPropertyDescriptor' on proxy: trap returned neither object nor undefined",
            ));
        }
        let target_desc = self.get_own_property(t, key)?;
        if r.is_undefined() {
            let Some(td) = target_desc else {
                return Ok(None);
            };
            if !td.configurable() {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap returned undefined for a non-configurable property",
                ));
            }
            if !self.is_extensible(t)? {
                return Err(self.type_error(
                    "'getOwnPropertyDescriptor' on proxy: trap returned undefined for a property of a non-extensible target",
                ));
            }
            return Ok(None);
        }
        let extensible = self.is_extensible(t)?;
        let d = self.to_property_descriptor(r)?;
        let result = complete(&d);
        if validate_and_apply(target_desc, extensible, &prop_desc(&result)).is_none() {
            return Err(self.type_error(
                "'getOwnPropertyDescriptor' on proxy: trap returned a descriptor incompatible with the target property",
            ));
        }
        if !result.configurable() {
            match target_desc {
                Some(td) if !td.configurable() => {
                    if d.writable == Some(false) && td.is_writable_data() {
                        return Err(self.type_error(
                            "'getOwnPropertyDescriptor' on proxy: trap reported non-writable for a writable property",
                        ));
                    }
                }
                _ => {
                    return Err(self.type_error(
                        "'getOwnPropertyDescriptor' on proxy: trap reported non-configurability for a configurable or missing property",
                    ));
                }
            }
        }
        Ok(Some(result))
    }

    /// `FromPropertyDescriptor` for a possibly partial descriptor.
    pub(crate) fn desc_to_object(&mut self, d: &Desc) -> Value {
        let o = self.new_object();
        let n = &self.names;
        let fields = [
            (n.value, d.value),
            (n.writable, d.writable.map(Value::bool)),
            (n.get, d.get),
            (n.set, d.set),
            (n.enumerable, d.enumerable.map(Value::bool)),
            (n.configurable, d.configurable.map(Value::bool)),
        ];
        for (k, v) in fields {
            if let Some(v) = v {
                self.put(o, PropKey::Str(k), v, WEC);
            }
        }
        Value::object(o)
    }

    pub(crate) fn proxy_define_own_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
        d: Desc,
    ) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "defineProperty")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.define_own_property(t, key, d));
        }
        let kv = self.key_to_value(key);
        let dobj = self.desc_to_object(&d);
        let r = self.call(trap, Value::object(h), &[Value::object(t), kv, dobj])?;
        if !self.to_boolean(r) {
            return Ok(false);
        }
        let target_desc = self.get_own_property(t, key)?;
        let extensible = self.is_extensible(t)?;
        let setting_config_false = d.configurable == Some(false);
        match target_desc {
            None => {
                if !extensible {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for adding a property to a non-extensible target",
                    ));
                }
                if setting_config_false {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining a non-configurable property that does not exist on the target",
                    ));
                }
            }
            Some(td) => {
                if validate_and_apply(Some(td), extensible, &d).is_none() {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for a descriptor incompatible with the target property",
                    ));
                }
                if setting_config_false && td.configurable() {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for defining a non-configurable property that is configurable on the target",
                    ));
                }
                if td.is_writable_data() && !td.configurable() && d.writable == Some(false) {
                    return Err(self.type_error(
                        "'defineProperty' on proxy: trap returned truish for making a non-configurable writable property non-writable",
                    ));
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_has(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "has")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.has_property(t, key));
        }
        let kv = self.key_to_value(key);
        let r = self.call(trap, Value::object(h), &[Value::object(t), kv])?;
        let b = self.to_boolean(r);
        if !b {
            if let Some(td) = self.get_own_property(t, key)? {
                if !td.configurable() {
                    return Err(self.type_error(
                        "'has' on proxy: trap returned falsish for a non-configurable property",
                    ));
                }
                if !self.is_extensible(t)? {
                    return Err(self.type_error(
                        "'has' on proxy: trap returned falsish for a property of a non-extensible target",
                    ));
                }
            }
        }
        Ok(b)
    }

    pub(crate) fn proxy_get(
        &mut self,
        o: ObjRef,
        key: PropKey,
        receiver: Value,
    ) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(o, "get")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.get_with(t, key, receiver));
        }
        let kv = self.key_to_value(key);
        let v = self.call(trap, Value::object(h), &[Value::object(t), kv, receiver])?;
        if let Some(td) = self.get_own_property(t, key)? {
            if !td.configurable() {
                match td.slot {
                    Slot::Data(tv) if !td.writable() && !self.same_value(v, tv) => {
                        return Err(self.type_error(
                            "'get' on proxy: trap result differs from the value of a non-writable, non-configurable property",
                        ));
                    }
                    Slot::Accessor(g, _) if g.is_undefined() && !v.is_undefined() => {
                        return Err(self.type_error(
                            "'get' on proxy: trap returned a value for a non-configurable accessor without a getter",
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(v)
    }

    pub(crate) fn proxy_set(
        &mut self,
        o: ObjRef,
        key: PropKey,
        v: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "set")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.set_with(t, key, v, receiver));
        }
        let kv = self.key_to_value(key);
        let r = self.call(trap, Value::object(h), &[Value::object(t), kv, v, receiver])?;
        if !self.to_boolean(r) {
            return Ok(false);
        }
        if let Some(td) = self.get_own_property(t, key)? {
            if !td.configurable() {
                match td.slot {
                    Slot::Data(tv) if !td.writable() && !self.same_value(v, tv) => {
                        return Err(self.type_error(
                            "'set' on proxy: trap returned truish for a non-writable, non-configurable property with a different value",
                        ));
                    }
                    Slot::Accessor(_, s) if s.is_undefined() => {
                        return Err(self.type_error(
                            "'set' on proxy: trap returned truish for a non-configurable accessor without a setter",
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_delete(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        let (t, h, trap) = self.proxy_trap(o, "deleteProperty")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.delete(t, key));
        }
        let kv = self.key_to_value(key);
        let r = self.call(trap, Value::object(h), &[Value::object(t), kv])?;
        if !self.to_boolean(r) {
            return Ok(false);
        }
        if let Some(td) = self.get_own_property(t, key)? {
            if !td.configurable() {
                return Err(self.type_error(
                    "'deleteProperty' on proxy: trap returned truish for a non-configurable property",
                ));
            }
            if !self.is_extensible(t)? {
                return Err(self.type_error(
                    "'deleteProperty' on proxy: trap returned truish for a property of a non-extensible target",
                ));
            }
        }
        Ok(true)
    }

    pub(crate) fn proxy_own_keys(&mut self, o: ObjRef) -> JsResult<Vec<PropKey>> {
        let (t, h, trap) = self.proxy_trap(o, "ownKeys")?;
        if trap.is_undefined() {
            return self.guarded(|rt| rt.own_keys(t));
        }
        let arr = self.call(trap, Value::object(h), &[Value::object(t)])?;
        let Some(ao) = arr.as_object() else {
            return Err(self.type_error("'ownKeys' on proxy: trap returned a non-object"));
        };
        let len = self.length_of(ao)?;
        if len > u32::MAX as f64 {
            return Err(self.range_error("'ownKeys' on proxy: trap result is too long"));
        }
        let mut keys: Vec<PropKey> = Vec::with_capacity((len as usize).min(1024));
        let mut seen = std::collections::HashSet::new();
        for i in 0..len as u32 {
            self.check_native_tick()?;
            let v = self.get(ao, PropKey::Index(i))?;
            if v.as_string().is_none() && v.as_symbol().is_none() {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result contains a value that is neither a string nor a symbol",
                ));
            }
            let k = self.to_property_key(v)?;
            if !seen.insert(k) {
                return Err(self.type_error("'ownKeys' on proxy: trap returned duplicate entries"));
            }
            keys.push(k);
        }
        let extensible = self.is_extensible(t)?;
        let target_keys = self.own_keys(t)?;
        let mut configurable = Vec::new();
        let mut nonconfigurable = Vec::new();
        for k in target_keys {
            match self.get_own_property(t, k)? {
                Some(p) if !p.configurable() => nonconfigurable.push(k),
                _ => configurable.push(k),
            }
        }
        if extensible && nonconfigurable.is_empty() {
            return Ok(keys);
        }
        let mut unchecked = seen;
        for k in nonconfigurable {
            if !unchecked.remove(&k) {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result did not include a non-configurable key of the target",
                ));
            }
        }
        if extensible {
            return Ok(keys);
        }
        for k in configurable {
            if !unchecked.remove(&k) {
                return Err(self.type_error(
                    "'ownKeys' on proxy: trap result did not include a key of the non-extensible target",
                ));
            }
        }
        if !unchecked.is_empty() {
            return Err(self.type_error(
                "'ownKeys' on proxy: trap returned extra keys but the proxy target is non-extensible",
            ));
        }
        Ok(keys)
    }

    /// `[[Call]]` of a proxy.
    pub(crate) fn proxy_call(&mut self, o: ObjRef, this: Value, args: &[Value]) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(o, "apply")?;
        if trap.is_undefined() {
            return self.call(Value::object(t), this, args);
        }
        let arr = self.new_array(args.to_vec());
        self.call(
            trap,
            Value::object(h),
            &[Value::object(t), this, Value::object(arr)],
        )
    }

    /// `[[Construct]]` of a proxy.
    pub(crate) fn proxy_construct(
        &mut self,
        o: ObjRef,
        args: &[Value],
        new_target: Value,
    ) -> JsResult<Value> {
        let (t, h, trap) = self.proxy_trap(o, "construct")?;
        if trap.is_undefined() {
            return self.construct(Value::object(t), args, Some(new_target));
        }
        let arr = self.new_array(args.to_vec());
        let r = self.call(
            trap,
            Value::object(h),
            &[Value::object(t), Value::object(arr), new_target],
        )?;
        if r.as_object().is_none() {
            return Err(self.type_error("proxy [[Construct]] must return an object"));
        }
        Ok(r)
    }

    /// `IsArray`, which looks through proxies.
    pub(crate) fn is_array_checked(&mut self, v: Value) -> JsResult<bool> {
        let mut cur = v;
        for _ in 0..self.limits.max_native_depth.max(1) {
            let Some(o) = cur.as_object() else {
                return Ok(false);
            };
            match self.heap.obj(o).map(|x| &x.class) {
                Some(ObjClass::Array { .. }) => return Ok(true),
                Some(ObjClass::Proxy { .. }) => {
                    let (t, _) = self.proxy_parts(o)?;
                    cur = Value::object(t);
                }
                _ => return Ok(false),
            }
        }
        Err(self.range_error("Maximum call stack size exceeded"))
    }
}
