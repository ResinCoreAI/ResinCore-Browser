//! Object internal methods (ECMA-262 §10.1 ordinary, §10.4.2 Array, §10.4.3 String) and the
//! property-descriptor machinery.

use super::builtins::typed::TaKey;
use super::heap::{CONFIGURABLE, ENUMERABLE, ObjClass, Prop, PropKey, Slot, WEC, WRITABLE};
use super::runtime::{JsResult, Runtime};
use super::value::{EnvRef, Kind, ObjRef, Value};

/// A (possibly partial) property descriptor.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Desc {
    pub(crate) value: Option<Value>,
    pub(crate) get: Option<Value>,
    pub(crate) set: Option<Value>,
    pub(crate) writable: Option<bool>,
    pub(crate) enumerable: Option<bool>,
    pub(crate) configurable: Option<bool>,
}

impl Desc {
    pub(crate) fn data(v: Value, flags: u8) -> Desc {
        Desc {
            value: Some(v),
            writable: Some(flags & WRITABLE != 0),
            enumerable: Some(flags & ENUMERABLE != 0),
            configurable: Some(flags & CONFIGURABLE != 0),
            ..Desc::default()
        }
    }

    pub(crate) fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub(crate) fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

/// Dense arrays may grow by at most this many holes in one write.
const MAX_HOLE_GROWTH: u32 = 1024;
/// Largest dense length.
pub(crate) const MAX_DENSE: u32 = 1 << 24;

/// `ValidateAndApplyPropertyDescriptor` (§10.1.6.3) without the storage: the property to
/// store, or `None` when the definition is rejected.
pub(crate) fn validate_and_apply(
    current: Option<Prop>,
    extensible: bool,
    d: &Desc,
) -> Option<Prop> {
    let Some(cur) = current else {
        if !extensible {
            return None;
        }
        let mut flags = 0;
        if d.enumerable == Some(true) {
            flags |= ENUMERABLE;
        }
        if d.configurable == Some(true) {
            flags |= CONFIGURABLE;
        }
        if d.is_accessor() {
            return Some(Prop {
                slot: Slot::Accessor(
                    d.get.unwrap_or(Value::UNDEFINED),
                    d.set.unwrap_or(Value::UNDEFINED),
                ),
                flags,
            });
        }
        if d.writable == Some(true) {
            flags |= WRITABLE;
        }
        return Some(Prop::data(d.value.unwrap_or(Value::UNDEFINED), flags));
    };
    if !cur.configurable() {
        if d.configurable == Some(true) {
            return None;
        }
        if d.enumerable.is_some_and(|e| e != cur.enumerable()) {
            return None;
        }
        let generic = !d.is_accessor() && !d.is_data();
        if !generic {
            match cur.slot {
                Slot::Data(v) => {
                    if d.is_accessor() {
                        return None;
                    }
                    if !cur.writable() {
                        if d.writable == Some(true) {
                            return None;
                        }
                        if let Some(nv) = d.value {
                            if !same_value(nv, v) {
                                return None;
                            }
                        }
                    }
                }
                Slot::Accessor(g, s) => {
                    if d.is_data() {
                        return None;
                    }
                    if d.get.is_some_and(|ng| ng != g) || d.set.is_some_and(|ns| ns != s) {
                        return None;
                    }
                }
            }
        }
    }
    // Apply.
    let mut flags = cur.flags;
    if let Some(e) = d.enumerable {
        flags = if e {
            flags | ENUMERABLE
        } else {
            flags & !ENUMERABLE
        };
    }
    if let Some(c) = d.configurable {
        flags = if c {
            flags | CONFIGURABLE
        } else {
            flags & !CONFIGURABLE
        };
    }
    let slot = match cur.slot {
        Slot::Data(v) if d.is_accessor() => {
            let _ = v;
            flags &= !WRITABLE;
            Slot::Accessor(
                d.get.unwrap_or(Value::UNDEFINED),
                d.set.unwrap_or(Value::UNDEFINED),
            )
        }
        Slot::Accessor(..) if d.is_data() => {
            flags = if d.writable == Some(true) {
                flags | WRITABLE
            } else {
                flags & !WRITABLE
            };
            Slot::Data(d.value.unwrap_or(Value::UNDEFINED))
        }
        Slot::Data(v) => {
            if let Some(w) = d.writable {
                flags = if w {
                    flags | WRITABLE
                } else {
                    flags & !WRITABLE
                };
            }
            Slot::Data(d.value.unwrap_or(v))
        }
        Slot::Accessor(g, s) => Slot::Accessor(d.get.unwrap_or(g), d.set.unwrap_or(s)),
    };
    Some(Prop { slot, flags })
}

/// `SameValue`.
pub(crate) fn same_value(a: Value, b: Value) -> bool {
    match (a.as_number(), b.as_number()) {
        (Some(x), Some(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else {
                x.to_bits() == y.to_bits()
            }
        }
        _ => a == b,
    }
}

impl Runtime {
    pub(crate) fn len_key(&self) -> PropKey {
        PropKey::Str(self.names.length)
    }

    /// `[[GetOwnProperty]]`.
    pub(crate) fn get_own_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<Option<Prop>> {
        if self.is_proxy(o) {
            return self.proxy_get_own_property(o, key);
        }
        if let Some(k) = self.ns_key(o, key) {
            return self.ns_get_own(o, k);
        }
        Ok(self.ordinary_get_own_property(o, key))
    }

    /// `[[GetOwnProperty]]` of a non-proxy object.
    pub(crate) fn ordinary_get_own_property(&mut self, o: ObjRef, key: PropKey) -> Option<Prop> {
        if let Some(k) = self.ta_key(o, key) {
            return match k {
                TaKey::Valid(_) => Some(Prop::data(self.ta_key_get(o, k), WEC)),
                TaKey::Invalid => None,
            };
        }
        let len_key = self.len_key();
        let obj = self.heap.obj(o)?;
        match &obj.class {
            ObjClass::Array {
                dense,
                length,
                length_writable,
            } => {
                if let PropKey::Index(i) = key {
                    if let Some(&v) = dense.get(i as usize) {
                        if !v.is_empty() {
                            return Some(Prop::data(v, WEC));
                        }
                    }
                } else if key == len_key {
                    let flags = if *length_writable { WRITABLE } else { 0 };
                    return Some(Prop::data(Value::number(*length as f64), flags));
                }
            }
            ObjClass::String(s) => {
                let s = *s;
                let len = self.heap.str_units(s).len();
                if let PropKey::Index(i) = key {
                    if (i as usize) < len {
                        let unit = self.heap.str_units(s).get(i as usize).copied().unwrap_or(0);
                        let r = self.single_unit_string(unit);
                        return Some(Prop::data(Value::string(r), ENUMERABLE));
                    }
                } else if key == len_key {
                    return Some(Prop::data(Value::number(len as f64), 0));
                }
            }
            ObjClass::Arguments { env: Some(e), map } => {
                if let PropKey::Index(i) = key {
                    if let Some(&slot) = map.get(i as usize) {
                        if slot != u32::MAX {
                            let (e, mut p) = (*e, obj.props.get(key).copied()?);
                            if let Slot::Data(_) = p.slot {
                                p.slot = Slot::Data(self.mapped_value(e, slot));
                            }
                            return Some(p);
                        }
                    }
                }
            }
            _ => {}
        }
        self.heap.obj(o)?.props.get(key).copied()
    }

    /// The mapped arguments entry for `key`, if any.
    fn arguments_mapping(&self, o: ObjRef, key: PropKey) -> Option<(EnvRef, u32)> {
        let PropKey::Index(i) = key else {
            return None;
        };
        match &self.heap.obj(o)?.class {
            ObjClass::Arguments { env: Some(e), map } => match map.get(i as usize) {
                Some(&s) if s != u32::MAX => Some((*e, s)),
                _ => None,
            },
            _ => None,
        }
    }

    fn mapped_value(&self, e: EnvRef, slot: u32) -> Value {
        match self.heap.env(e) {
            Some(super::heap::Env::Decl { slots, .. }) => slots
                .get(slot as usize)
                .copied()
                .unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        }
    }

    fn set_mapped_value(&mut self, e: EnvRef, slot: u32, v: Value) {
        if let Some(super::heap::Env::Decl { slots, .. }) = self.heap.env_mut(e) {
            if let Some(s) = slots.get_mut(slot as usize) {
                *s = v;
            }
        }
    }

    fn unmap_argument(&mut self, o: ObjRef, key: PropKey) {
        if let (PropKey::Index(i), Some(obj)) = (key, self.heap.obj_mut(o)) {
            if let ObjClass::Arguments { map, .. } = &mut obj.class {
                if let Some(s) = map.get_mut(i as usize) {
                    *s = u32::MAX;
                }
            }
        }
    }

    /// Interned one-unit string.
    pub(crate) fn single_unit_string(&mut self, unit: u16) -> super::value::StrRef {
        self.heap.intern(&[unit])
    }

    /// `[[DefineOwnProperty]]`.
    pub(crate) fn define_own_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
        d: Desc,
    ) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_define_own_property(o, key, d);
        }
        if let Some(k) = self.ta_key(o, key) {
            return self.ta_define(o, k, &d);
        }
        if let Some(k) = self.ns_key(o, key) {
            return self.ns_define(o, k, &d);
        }
        let len_key = self.len_key();
        let is_array = matches!(
            self.heap.obj(o).map(|x| &x.class),
            Some(ObjClass::Array { .. })
        );
        if is_array {
            if key == len_key {
                return self.array_set_length(o, d);
            }
            if let PropKey::Index(i) = key {
                return Ok(self.array_define_index(o, i, d));
            }
        }
        if let Some(ObjClass::String(s)) = self.heap.obj(o).map(|x| &x.class) {
            let len = self.heap.str_units(*s).len();
            let virtual_prop = match key {
                PropKey::Index(i) => (i as usize) < len,
                k => k == len_key,
            };
            if virtual_prop {
                let cur = self.ordinary_get_own_property(o, key);
                // Non-configurable, non-writable: only compatible definitions succeed.
                return Ok(validate_and_apply(cur, false, &d).is_some());
            }
        }
        if let Some((e, slot)) = self.arguments_mapping(o, key) {
            // §10.4.4.2 [[DefineOwnProperty]] of a mapped arguments object.
            let mut d2 = d;
            if d.is_data() && d.value.is_none() && d.writable == Some(false) {
                d2.value = Some(self.mapped_value(e, slot));
            }
            // The stored value must be current before validation.
            let cur = self.mapped_value(e, slot);
            if let Some(obj) = self.heap.obj_mut(o) {
                if let Some(p) = obj.props.get_mut(key) {
                    if let Slot::Data(_) = p.slot {
                        p.slot = Slot::Data(cur);
                    }
                }
            }
            if !self.ordinary_define(o, key, d2) {
                return Ok(false);
            }
            if d.get.is_some() || d.set.is_some() {
                self.unmap_argument(o, key);
            } else {
                if let Some(v) = d.value {
                    self.set_mapped_value(e, slot, v);
                }
                if d.writable == Some(false) {
                    self.unmap_argument(o, key);
                }
            }
            return Ok(true);
        }
        Ok(self.ordinary_define(o, key, d))
    }

    fn ordinary_define(&mut self, o: ObjRef, key: PropKey, d: Desc) -> bool {
        let Some(obj) = self.heap.obj(o) else {
            return false;
        };
        let cur = obj.props.get(key).copied();
        let extensible = obj.extensible;
        match validate_and_apply(cur, extensible, &d) {
            Some(p) => {
                if cur.is_none() {
                    self.heap.charge(super::heap::PROP_BYTES);
                }
                if let Some(obj) = self.heap.obj_mut(o) {
                    obj.props.set(key, p);
                }
                true
            }
            None => false,
        }
    }

    fn array_define_index(&mut self, o: ObjRef, i: u32, d: Desc) -> bool {
        let Some(obj) = self.heap.obj(o) else {
            return false;
        };
        let ObjClass::Array {
            dense,
            length,
            length_writable,
        } = &obj.class
        else {
            return false;
        };
        let (length, length_writable) = (*length, *length_writable);
        if i >= length && !length_writable {
            return false;
        }
        let in_dense = dense.get(i as usize).is_some_and(|v| !v.is_empty());
        let cur = if in_dense {
            dense.get(i as usize).map(|&v| Prop::data(v, WEC))
        } else {
            obj.props.get(PropKey::Index(i)).copied()
        };
        let dense_len = dense.len() as u32;
        let has_sparse = obj.props.has_index_keys();
        let extensible = obj.extensible;
        let Some(p) = validate_and_apply(cur, extensible, &d) else {
            return false;
        };
        let plain = matches!(p.slot, Slot::Data(_)) && p.flags == WEC;
        let Some(obj) = self.heap.obj_mut(o) else {
            return false;
        };
        let ObjClass::Array { dense, length, .. } = &mut obj.class else {
            return false;
        };
        let mut charged = 0;
        if plain && (in_dense || cur.is_none()) {
            let Slot::Data(v) = p.slot else {
                return false;
            };
            if (i as usize) < dense.len() {
                dense[i as usize] = v;
            } else if !has_sparse && i < MAX_DENSE && i.saturating_sub(dense_len) <= MAX_HOLE_GROWTH
            {
                let before = dense.capacity();
                dense.resize(i as usize, Value::EMPTY);
                dense.push(v);
                charged = (dense.capacity() - before) * 8;
            } else {
                obj.props.set(PropKey::Index(i), p);
                charged = super::heap::PROP_BYTES;
            }
        } else {
            if in_dense {
                if let Some(slot) = dense.get_mut(i as usize) {
                    *slot = Value::EMPTY;
                }
            }
            obj.props.set(PropKey::Index(i), p);
            charged = super::heap::PROP_BYTES;
        }
        if i >= *length {
            *length = i + 1;
        }
        self.heap.charge(charged);
        true
    }

    /// `ArraySetLength` (§10.4.2.4).
    fn array_set_length(&mut self, o: ObjRef, d: Desc) -> JsResult<bool> {
        let Some(v) = d.value else {
            return Ok(self.array_length_attrs(o, &d, None));
        };
        let new_len = self.to_uint32(v)?;
        let number_len = self.to_number(v)?;
        if new_len as f64 != number_len {
            return Err(self.range_error("Invalid array length"));
        }
        Ok(self.array_length_attrs(o, &d, Some(new_len)))
    }

    fn array_length_attrs(&mut self, o: ObjRef, d: &Desc, new_len: Option<u32>) -> bool {
        let Some(obj) = self.heap.obj(o) else {
            return false;
        };
        let ObjClass::Array {
            length,
            length_writable,
            ..
        } = &obj.class
        else {
            return false;
        };
        let (old_len, writable) = (*length, *length_writable);
        // Validate the attribute change against the current non-configurable `length`.
        if d.configurable == Some(true) || d.enumerable == Some(true) || d.is_accessor() {
            return false;
        }
        if !writable && d.writable == Some(true) {
            return false;
        }
        let Some(new_len) = new_len else {
            if d.writable == Some(false) {
                self.set_length_writable(o, false);
            }
            return true;
        };
        if new_len == old_len {
            if d.writable == Some(false) {
                self.set_length_writable(o, false);
            }
            return true;
        }
        if !writable {
            return false;
        }
        let mut final_len = new_len;
        let mut ok = true;
        if new_len < old_len {
            // Delete sparse index properties >= new_len from the highest; stop at a
            // non-configurable one.
            let Some(obj) = self.heap.obj(o) else {
                return false;
            };
            let mut sparse: Vec<(u32, bool)> = obj
                .props
                .entries
                .iter()
                .filter_map(|(k, p)| match k {
                    PropKey::Index(i) if *i >= new_len => Some((*i, p.configurable())),
                    _ => None,
                })
                .collect();
            sparse.sort_unstable_by_key(|e| std::cmp::Reverse(e.0));
            for (i, configurable) in sparse {
                if !configurable {
                    final_len = i + 1;
                    ok = false;
                    break;
                }
                if let Some(obj) = self.heap.obj_mut(o) {
                    obj.props.remove(PropKey::Index(i));
                }
            }
        }
        if let Some(obj) = self.heap.obj_mut(o) {
            if let ObjClass::Array { dense, length, .. } = &mut obj.class {
                if (final_len as usize) < dense.len() {
                    dense.truncate(final_len as usize);
                }
                *length = final_len;
            }
        }
        if d.writable == Some(false) {
            self.set_length_writable(o, false);
        }
        ok
    }

    fn set_length_writable(&mut self, o: ObjRef, w: bool) {
        if let Some(obj) = self.heap.obj_mut(o) {
            if let ObjClass::Array {
                length_writable, ..
            } = &mut obj.class
            {
                *length_writable = w;
            }
        }
    }

    /// `[[GetPrototypeOf]]`.
    pub(crate) fn get_prototype_of(&mut self, o: ObjRef) -> JsResult<Option<ObjRef>> {
        if self.is_proxy(o) {
            return self.proxy_get_prototype_of(o);
        }
        Ok(self.heap.obj(o).and_then(|x| x.proto))
    }

    pub(crate) fn is_proxy(&self, o: ObjRef) -> bool {
        matches!(
            self.heap.obj(o).map(|x| &x.class),
            Some(ObjClass::Proxy { .. })
        )
    }

    /// `[[SetPrototypeOf]]`.
    pub(crate) fn set_prototype_of(&mut self, o: ObjRef, proto: Option<ObjRef>) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_set_prototype_of(o, proto);
        }
        Ok(self.ordinary_set_prototype_of(o, proto))
    }

    fn ordinary_set_prototype_of(&mut self, o: ObjRef, proto: Option<ObjRef>) -> bool {
        let Some(obj) = self.heap.obj(o) else {
            return false;
        };
        if obj.proto == proto {
            return true;
        }
        if !obj.extensible {
            return false;
        }
        let mut p = proto;
        let mut hops = 0usize;
        while let Some(r) = p {
            if r == o {
                return false;
            }
            // A proxy ends the loop check (its [[GetPrototypeOf]] is not ordinary).
            if self.is_proxy(r) {
                break;
            }
            p = self.heap.obj(r).and_then(|x| x.proto);
            hops += 1;
            if hops > 1_000_000 {
                return false;
            }
        }
        if let Some(obj) = self.heap.obj_mut(o) {
            obj.proto = proto;
        }
        true
    }

    pub(crate) fn is_extensible(&mut self, o: ObjRef) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_is_extensible(o);
        }
        Ok(self.heap.obj(o).is_some_and(|x| x.extensible))
    }

    pub(crate) fn prevent_extensions(&mut self, o: ObjRef) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_prevent_extensions(o);
        }
        // Arrays keep their dense storage: new indices are refused by `extensible`.
        if let Some(obj) = self.heap.obj_mut(o) {
            obj.extensible = false;
        }
        Ok(true)
    }

    /// `[[HasProperty]]`.
    pub(crate) fn has_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        let mut cur = Some(o);
        while let Some(r) = cur {
            if self.is_proxy(r) {
                return self.proxy_has(r, key);
            }
            if let Some(k) = self.ta_key(r, key) {
                return Ok(matches!(k, TaKey::Valid(_)));
            }
            if let Some(k) = self.ns_key(r, key) {
                return Ok(k.is_some());
            }
            if self.get_own_property(r, key)?.is_some() {
                return Ok(true);
            }
            cur = self.get_prototype_of(r)?;
        }
        Ok(false)
    }

    /// `[[Get]]` with an explicit receiver.
    pub(crate) fn get_with(&mut self, o: ObjRef, key: PropKey, receiver: Value) -> JsResult<Value> {
        let mut cur = Some(o);
        while let Some(r) = cur {
            if let Some(obj) = self.heap.obj(r) {
                // Fast path: ordinary own data property.
                if !matches!(
                    obj.class,
                    ObjClass::Array { .. }
                        | ObjClass::String(_)
                        | ObjClass::Arguments { env: Some(_), .. }
                        | ObjClass::Proxy { .. }
                        | ObjClass::TypedArray(_)
                        | ObjClass::ModuleNamespace(_)
                ) {
                    match obj.props.get(key) {
                        Some(Prop {
                            slot: Slot::Data(v),
                            ..
                        }) => return Ok(self.root(*v)),
                        Some(Prop {
                            slot: Slot::Accessor(g, _),
                            ..
                        }) => {
                            let g = *g;
                            if g.is_undefined() {
                                return Ok(Value::UNDEFINED);
                            }
                            return self.call(g, receiver, &[]);
                        }
                        None => {
                            cur = obj.proto;
                            continue;
                        }
                    }
                }
            }
            if self.is_proxy(r) {
                return self.proxy_get(r, key, receiver);
            }
            if let Some(k) = self.ta_key(r, key) {
                return Ok(self.ta_key_get(r, k));
            }
            if let Some(k) = self.ns_key(r, key) {
                return match k {
                    Some(i) => self.ns_get(r, i),
                    None => Ok(Value::UNDEFINED),
                };
            }
            match self.get_own_property(r, key)? {
                Some(Prop {
                    slot: Slot::Data(v),
                    ..
                }) => return Ok(self.root(v)),
                Some(Prop {
                    slot: Slot::Accessor(g, _),
                    ..
                }) => {
                    if g.is_undefined() {
                        return Ok(Value::UNDEFINED);
                    }
                    return self.call(g, receiver, &[]);
                }
                None => cur = self.get_prototype_of(r)?,
            }
        }
        Ok(Value::UNDEFINED)
    }

    /// `[[Get]]`.
    pub(crate) fn get(&mut self, o: ObjRef, key: PropKey) -> JsResult<Value> {
        self.get_with(o, key, Value::object(o))
    }

    /// `GetV`: property lookup on any value (primitives use their prototype).
    pub(crate) fn get_v(&mut self, v: Value, key: PropKey) -> JsResult<Value> {
        match v.kind() {
            Kind::Object(o) => self.get_with(o, key, v),
            Kind::String(s) => {
                let len_key = self.len_key();
                let len = self.heap.str_units(s).len();
                if key == len_key {
                    return Ok(Value::number(len as f64));
                }
                if let PropKey::Index(i) = key {
                    if (i as usize) < len {
                        let u = self.heap.str_units(s)[i as usize];
                        return Ok(Value::string(self.single_unit_string(u)));
                    }
                }
                let p = self.intr.string_proto;
                self.get_with(p, key, v)
            }
            Kind::Number(_) => {
                let p = self.intr.number_proto;
                self.get_with(p, key, v)
            }
            Kind::Bool(_) => {
                let p = self.intr.boolean_proto;
                self.get_with(p, key, v)
            }
            Kind::Symbol(_) => {
                let p = self.intr.symbol_proto;
                self.get_with(p, key, v)
            }
            Kind::BigInt(_) => {
                let p = self.intr.b3.bigint_proto;
                self.get_with(p, key, v)
            }
            Kind::Undefined | Kind::Null | Kind::Empty => {
                let what = if v == Value::NULL {
                    "null"
                } else {
                    "undefined"
                };
                let k = self.key_display(key);
                Err(self.type_error(&format!("Cannot read properties of {what} (reading '{k}')")))
            }
        }
    }

    pub(crate) fn key_display(&self, key: PropKey) -> String {
        match key {
            PropKey::Index(i) => i.to_string(),
            PropKey::Str(s) => self.rust_string(s),
            PropKey::Sym(_) => "Symbol()".into(),
        }
    }

    /// `[[Set]]` (OrdinarySet, §10.1.9.2) — returns whether it succeeded.
    pub(crate) fn set_with(
        &mut self,
        o: ObjRef,
        key: PropKey,
        v: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        // Fast path: own writable data property on an ordinary object, receiver is `o`.
        if receiver == Value::object(o) {
            if let Some(obj) = self.heap.obj_mut(o) {
                match &mut obj.class {
                    ObjClass::Array { dense, .. } => {
                        if let PropKey::Index(i) = key {
                            if let Some(slot) = dense.get_mut(i as usize) {
                                if !slot.is_empty() {
                                    *slot = v;
                                    return Ok(true);
                                }
                            }
                        }
                    }
                    ObjClass::String(_)
                    | ObjClass::Arguments { env: Some(_), .. }
                    | ObjClass::Proxy { .. }
                    | ObjClass::TypedArray(_) => {}
                    _ => {
                        if let Some(p) = obj.props.get_mut(key) {
                            if let Slot::Data(_) = p.slot {
                                if p.writable() {
                                    p.slot = Slot::Data(v);
                                    return Ok(true);
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut cur = Some(o);
        let mut found: Option<Prop> = None;
        while let Some(r) = cur {
            if self.is_proxy(r) {
                return self.proxy_set(r, key, v, receiver);
            }
            if matches!(
                self.heap.obj(r).map(|x| &x.class),
                Some(ObjClass::ModuleNamespace(_))
            ) {
                return Ok(false);
            }
            if let Some(k) = self.ta_key(r, key) {
                if receiver == Value::object(r) {
                    self.ta_set_element(r, k, v)?;
                    return Ok(true);
                }
                if matches!(k, TaKey::Invalid) {
                    return Ok(true);
                }
                found = Some(Prop::data(Value::UNDEFINED, WEC));
                break;
            }
            if let Some(p) = self.get_own_property(r, key)? {
                found = Some(p);
                break;
            }
            cur = self.get_prototype_of(r)?;
        }
        match found {
            Some(Prop {
                slot: Slot::Accessor(_, s),
                ..
            }) => {
                if s.is_undefined() {
                    return Ok(false);
                }
                self.call(s, receiver, &[v])?;
                Ok(true)
            }
            Some(p) if !p.writable() => Ok(false),
            _ => {
                let Some(recv) = receiver.as_object() else {
                    return Ok(false);
                };
                match self.get_own_property(recv, key)? {
                    Some(existing) => {
                        if matches!(existing.slot, Slot::Accessor(..)) || !existing.writable() {
                            return Ok(false);
                        }
                        self.define_own_property(
                            recv,
                            key,
                            Desc {
                                value: Some(v),
                                ..Desc::default()
                            },
                        )
                    }
                    None => self.define_own_property(recv, key, Desc::data(v, WEC)),
                }
            }
        }
    }

    /// `Set(O, P, V, Throw)`.
    pub(crate) fn set(&mut self, o: ObjRef, key: PropKey, v: Value, throw: bool) -> JsResult<()> {
        let ok = self.set_with(o, key, v, Value::object(o))?;
        if !ok && throw {
            let k = self.key_display(key);
            return Err(self.type_error(&format!("Cannot assign to read only property '{k}'")));
        }
        Ok(())
    }

    /// `PutValue` on a property reference whose base may be a primitive.
    pub(crate) fn put_v(
        &mut self,
        base: Value,
        key: PropKey,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        let ok = match base.kind() {
            Kind::Object(o) => self.set_with(o, key, v, base)?,
            Kind::Undefined | Kind::Null | Kind::Empty => {
                let what = if base == Value::NULL {
                    "null"
                } else {
                    "undefined"
                };
                let k = self.key_display(key);
                return Err(
                    self.type_error(&format!("Cannot set properties of {what} (setting '{k}')"))
                );
            }
            _ => {
                let proto = match base.kind() {
                    Kind::String(_) => self.intr.string_proto,
                    Kind::Number(_) => self.intr.number_proto,
                    Kind::Bool(_) => self.intr.boolean_proto,
                    Kind::BigInt(_) => self.intr.b3.bigint_proto,
                    _ => self.intr.symbol_proto,
                };
                if base.as_string().is_some() {
                    // String indices and length are read-only own properties.
                    let len_key = self.len_key();
                    let len = base
                        .as_string()
                        .map(|s| self.heap.str_units(s).len())
                        .unwrap_or(0);
                    let own =
                        key == len_key || matches!(key, PropKey::Index(i) if (i as usize) < len);
                    if own {
                        false
                    } else {
                        self.set_with(proto, key, v, base)?
                    }
                } else {
                    self.set_with(proto, key, v, base)?
                }
            }
        };
        if !ok && strict {
            let k = self.key_display(key);
            return Err(self.type_error(&format!("Cannot assign to read only property '{k}'")));
        }
        Ok(())
    }

    /// `[[Delete]]`.
    pub(crate) fn delete(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_delete(o, key);
        }
        if let Some(k) = self.ta_key(o, key) {
            return Ok(matches!(k, TaKey::Invalid));
        }
        if let Some(k) = self.ns_key(o, key) {
            return Ok(k.is_none());
        }
        let len_key = self.len_key();
        let Some(obj) = self.heap.obj_mut(o) else {
            return Ok(true);
        };
        match &mut obj.class {
            ObjClass::Array { dense, .. } => {
                if key == len_key {
                    return Ok(false);
                }
                if let PropKey::Index(i) = key {
                    if let Some(slot) = dense.get_mut(i as usize) {
                        if !slot.is_empty() {
                            *slot = Value::EMPTY;
                            while dense.last().is_some_and(|v| v.is_empty()) {
                                dense.pop();
                            }
                            return Ok(true);
                        }
                    }
                }
            }
            ObjClass::String(s) => {
                let s = *s;
                let len = self.heap.str_units(s).len();
                if key == len_key || matches!(key, PropKey::Index(i) if (i as usize) < len) {
                    return Ok(false);
                }
            }
            _ => {}
        }
        let Some(obj) = self.heap.obj_mut(o) else {
            return Ok(true);
        };
        match obj.props.get(key) {
            None => Ok(true),
            Some(p) if p.configurable() => {
                obj.props.remove(key);
                self.unmap_argument(o, key);
                Ok(true)
            }
            Some(_) => Ok(false),
        }
    }

    /// `[[OwnPropertyKeys]]` in spec order.
    pub(crate) fn own_keys(&mut self, o: ObjRef) -> JsResult<Vec<PropKey>> {
        if self.is_proxy(o) {
            return self.proxy_own_keys(o);
        }
        Ok(self.ordinary_own_keys(o))
    }

    pub(crate) fn ordinary_own_keys(&mut self, o: ObjRef) -> Vec<PropKey> {
        let len_key = self.len_key();
        let ta_len = self.ta_data(o).map(|t| self.ta_len(&t));
        let ns_keys = self.ns_keys(o);
        let Some(obj) = self.heap.obj(o) else {
            return Vec::new();
        };
        let mut idx: Vec<u32> = Vec::new();
        let mut strs: Vec<PropKey> = Vec::new();
        let mut syms: Vec<PropKey> = Vec::new();
        match &obj.class {
            ObjClass::Array { dense, .. } => {
                for (i, v) in dense.iter().enumerate() {
                    if !v.is_empty() {
                        idx.push(i as u32);
                    }
                }
                strs.push(len_key);
            }
            ObjClass::String(s) => {
                let len = self.heap.str_units(*s).len() as u32;
                idx.extend(0..len);
                strs.push(len_key);
            }
            ObjClass::TypedArray(_) => idx.extend(0..ta_len.unwrap_or(0) as u32),
            ObjClass::ModuleNamespace(_) => strs.extend(ns_keys),
            _ => {}
        }
        let dense_count = idx.len();
        for (k, _) in &obj.props.entries {
            match k {
                PropKey::Index(i) => idx.push(*i),
                PropKey::Str(_) => strs.push(*k),
                PropKey::Sym(s) => {
                    if !self.heap.is_private(*s) {
                        syms.push(*k);
                    }
                }
            }
        }
        if idx.len() > dense_count || !matches!(obj.class, ObjClass::Array { .. }) {
            idx.sort_unstable();
            idx.dedup();
        }
        let mut out: Vec<PropKey> = idx.into_iter().map(PropKey::Index).collect();
        out.extend(strs);
        out.extend(syms);
        out
    }

    /// `DefinePropertyOrThrow`.
    pub(crate) fn define_or_throw(&mut self, o: ObjRef, key: PropKey, d: Desc) -> JsResult<()> {
        if self.define_own_property(o, key, d)? {
            Ok(())
        } else {
            let k = self.key_display(key);
            Err(self.type_error(&format!("Cannot redefine property: {k}")))
        }
    }

    /// `CreateDataProperty`.
    pub(crate) fn create_data_property(
        &mut self,
        o: ObjRef,
        key: PropKey,
        v: Value,
    ) -> JsResult<bool> {
        self.define_own_property(o, key, Desc::data(v, WEC))
    }

    /// `CreateDataPropertyOrThrow`.
    pub(crate) fn create_data_property_or_throw(
        &mut self,
        o: ObjRef,
        key: PropKey,
        v: Value,
    ) -> JsResult<()> {
        if self.create_data_property(o, key, v)? {
            Ok(())
        } else {
            let k = self.key_display(key);
            Err(self.type_error(&format!("Cannot define property {k}")))
        }
    }

    /// `HasOwnProperty`.
    pub(crate) fn has_own_property(&mut self, o: ObjRef, key: PropKey) -> JsResult<bool> {
        Ok(self.get_own_property(o, key)?.is_some())
    }

    /// `SetIntegrityLevel` (`sealed` or `frozen`).
    pub(crate) fn set_integrity_level(&mut self, o: ObjRef, frozen: bool) -> JsResult<bool> {
        if !self.prevent_extensions(o)? {
            return Ok(false);
        }
        let keys = self.own_keys(o)?;
        for k in keys {
            let d = if frozen {
                match self.get_own_property(o, k)? {
                    Some(Prop {
                        slot: Slot::Accessor(..),
                        ..
                    }) => Desc {
                        configurable: Some(false),
                        ..Desc::default()
                    },
                    Some(_) => Desc {
                        configurable: Some(false),
                        writable: Some(false),
                        ..Desc::default()
                    },
                    None => continue,
                }
            } else {
                Desc {
                    configurable: Some(false),
                    ..Desc::default()
                }
            };
            self.define_or_throw(o, k, d)?;
        }
        Ok(true)
    }

    /// `TestIntegrityLevel`.
    pub(crate) fn test_integrity_level(&mut self, o: ObjRef, frozen: bool) -> JsResult<bool> {
        if self.is_extensible(o)? {
            return Ok(false);
        }
        let keys = self.own_keys(o)?;
        for k in keys {
            if let Some(p) = self.get_own_property(o, k)? {
                if p.configurable() {
                    return Ok(false);
                }
                if frozen && matches!(p.slot, Slot::Data(_)) && p.writable() {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// `ToPropertyDescriptor`.
    pub(crate) fn to_property_descriptor(&mut self, v: Value) -> JsResult<Desc> {
        let Some(o) = v.as_object() else {
            return Err(self.type_error("Property description must be an object"));
        };
        let n = |s| PropKey::Str(s);
        let mut d = Desc::default();
        let names = [
            self.names.enumerable,
            self.names.configurable,
            self.names.value,
            self.names.writable,
            self.names.get,
            self.names.set,
        ];
        for (i, name) in names.into_iter().enumerate() {
            if self.has_property(o, n(name))? {
                let x = self.get(o, n(name))?;
                match i {
                    0 => d.enumerable = Some(self.to_boolean(x)),
                    1 => d.configurable = Some(self.to_boolean(x)),
                    2 => d.value = Some(x),
                    3 => d.writable = Some(self.to_boolean(x)),
                    4 => {
                        if !x.is_undefined() && !self.is_callable(x) {
                            return Err(self.type_error("Getter must be a function"));
                        }
                        d.get = Some(x);
                    }
                    _ => {
                        if !x.is_undefined() && !self.is_callable(x) {
                            return Err(self.type_error("Setter must be a function"));
                        }
                        d.set = Some(x);
                    }
                }
            }
        }
        if d.is_accessor() && d.is_data() {
            return Err(self.type_error(
                "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
            ));
        }
        Ok(d)
    }

    /// `FromPropertyDescriptor`.
    pub(crate) fn property_descriptor_object(&mut self, p: Option<Prop>) -> Value {
        let Some(p) = p else {
            return Value::UNDEFINED;
        };
        let o = self.new_object();
        let put = |rt: &mut Runtime, name, v| {
            rt.put(o, PropKey::Str(name), v, WEC);
        };
        match p.slot {
            Slot::Data(v) => {
                put(self, self.names.value, v);
                put(self, self.names.writable, Value::bool(p.writable()));
            }
            Slot::Accessor(g, s) => {
                put(self, self.names.get, g);
                put(self, self.names.set, s);
            }
        }
        put(self, self.names.enumerable, Value::bool(p.enumerable()));
        put(self, self.names.configurable, Value::bool(p.configurable()));
        Value::object(o)
    }
}
