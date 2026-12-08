//! `Map`, `Set`, `WeakMap`, `WeakSet` and their iterators (ECMA-262 §24).

use crate::vm::heap::{CONFIGURABLE, IterKind, MapData, ObjClass, PropKey, WC};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{Abrupt, JsResult, Runtime};
use crate::vm::value::{Kind, ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let si = rt.names.sym_iterator;
    let sp = PropKey::Sym(rt.names.sym_species);
    let size_key = rt.key("size");

    // Map
    let mp = rt.intr.map_proto;
    let map = rt.make_ctor("Map", 0, map_ctor, mp);
    rt.set_global_prop("Map", Value::object(map));
    rt.define_getter(map, sp, "[Symbol.species]", species);
    rt.define_method(mp, "get", 1, map_get);
    rt.define_method(mp, "set", 2, map_set);
    rt.define_method(mp, "has", 1, map_has);
    rt.define_method(mp, "delete", 1, map_delete);
    rt.define_method(mp, "clear", 0, map_clear);
    rt.define_method(mp, "forEach", 1, map_for_each);
    rt.define_method(mp, "keys", 0, map_keys);
    rt.define_method(mp, "values", 0, map_values);
    let entries = rt.native_fn("entries", 0, map_entries, false);
    rt.put_str(mp, "entries", Value::object(entries), WC);
    rt.put(mp, PropKey::Sym(si), Value::object(entries), WC);
    rt.define_getter(mp, size_key, "size", map_size);
    let t = rt.new_str("Map");
    rt.put(mp, tag, t, CONFIGURABLE);

    // Set
    let sp_ = rt.intr.set_proto;
    let set = rt.make_ctor("Set", 0, set_ctor, sp_);
    rt.set_global_prop("Set", Value::object(set));
    rt.define_getter(set, sp, "[Symbol.species]", species);
    rt.define_method(sp_, "add", 1, set_add);
    rt.define_method(sp_, "has", 1, set_has);
    rt.define_method(sp_, "delete", 1, set_delete);
    rt.define_method(sp_, "clear", 0, set_clear);
    rt.define_method(sp_, "forEach", 1, set_for_each);
    rt.define_method(sp_, "entries", 0, set_entries);
    let values = rt.native_fn("values", 0, set_values, false);
    rt.put_str(sp_, "values", Value::object(values), WC);
    rt.put_str(sp_, "keys", Value::object(values), WC);
    rt.put(sp_, PropKey::Sym(si), Value::object(values), WC);
    rt.define_getter(sp_, size_key, "size", set_size);
    let t = rt.new_str("Set");
    rt.put(sp_, tag, t, CONFIGURABLE);

    // WeakMap / WeakSet
    let wmp = rt.intr.weakmap_proto;
    let wm = rt.make_ctor("WeakMap", 0, weakmap_ctor, wmp);
    rt.set_global_prop("WeakMap", Value::object(wm));
    rt.define_method(wmp, "get", 1, weakmap_get);
    rt.define_method(wmp, "set", 2, weakmap_set);
    rt.define_method(wmp, "has", 1, weakmap_has);
    rt.define_method(wmp, "delete", 1, weakmap_delete);
    let t = rt.new_str("WeakMap");
    rt.put(wmp, tag, t, CONFIGURABLE);
    let wsp = rt.intr.weakset_proto;
    let ws = rt.make_ctor("WeakSet", 0, weakset_ctor, wsp);
    rt.set_global_prop("WeakSet", Value::object(ws));
    rt.define_method(wsp, "add", 1, weakset_add);
    rt.define_method(wsp, "has", 1, weakset_has);
    rt.define_method(wsp, "delete", 1, weakset_delete);
    let t = rt.new_str("WeakSet");
    rt.put(wsp, tag, t, CONFIGURABLE);

    // Iterators
    let mip = rt.intr.map_iter_proto;
    rt.define_method(mip, "next", 0, map_iter_next);
    let t = rt.new_str("Map Iterator");
    rt.put(mip, tag, t, CONFIGURABLE);
    let sip = rt.intr.set_iter_proto;
    rt.define_method(sip, "next", 0, set_iter_next);
    let t = rt.new_str("Set Iterator");
    rt.put(sip, tag, t, CONFIGURABLE);
}

fn species(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coll {
    Map,
    Set,
}

impl Runtime {
    /// The key a `Map`/`Set` stores for `v` (SameValueZero): `-0` becomes `+0`, strings their
    /// interned copy. `None` for a string that was never interned (so no entry has it).
    fn canonical_key(&mut self, v: Value, insert: bool) -> Option<Value> {
        match v.kind() {
            Kind::Number(0.0) => Some(Value::number(0.0)),
            Kind::String(s) => {
                if insert {
                    Some(Value::string(self.heap.intern_ref(s)))
                } else {
                    let js = self.heap.strings.get(s.0)?;
                    if js.interned {
                        return Some(v);
                    }
                    self.heap
                        .interned
                        .get(&*js.units)
                        .map(|&r| Value::string(r))
                }
            }
            _ => Some(v),
        }
    }

    fn map_data(&mut self, o: ObjRef) -> Option<&mut MapData> {
        match self.heap.obj_mut(o).map(|x| &mut x.class) {
            Some(ObjClass::Map(d) | ObjClass::Set(d)) => Some(d),
            _ => None,
        }
    }

    fn this_coll(&mut self, this: Value, which: Coll, method: &str) -> JsResult<ObjRef> {
        let ok = this
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| {
                matches!(
                    (&o.class, which),
                    (ObjClass::Map(_), Coll::Map) | (ObjClass::Set(_), Coll::Set)
                )
            });
        match this.as_object() {
            Some(o) if ok => Ok(o),
            _ => {
                let n = if which == Coll::Map { "Map" } else { "Set" };
                Err(self.type_error(&format!(
                    "Method {n}.prototype.{method} called on incompatible receiver"
                )))
            }
        }
    }

    fn coll_find(&mut self, o: ObjRef, key: Value) -> Option<u32> {
        let k = self.canonical_key(key, false)?;
        self.map_data(o).and_then(|d| d.index.get(&k).copied())
    }

    fn coll_get(&mut self, o: ObjRef, key: Value) -> Option<Value> {
        let i = self.coll_find(o, key)?;
        let d = self.map_data(o)?;
        d.entries.get(i as usize).copied().flatten().map(|(_, v)| v)
    }

    fn coll_set(&mut self, o: ObjRef, key: Value, v: Value) {
        let Some(k) = self.canonical_key(key, true) else {
            return;
        };
        let Some(d) = self.map_data(o) else {
            return;
        };
        if let Some(&i) = d.index.get(&k) {
            if let Some(Some(e)) = d.entries.get_mut(i as usize) {
                e.1 = v;
            }
            return;
        }
        let i = d.entries.len() as u32;
        d.entries.push(Some((k, v)));
        d.index.insert(k, i);
        self.heap.charge(40);
    }

    fn coll_delete(&mut self, o: ObjRef, key: Value) -> bool {
        let Some(k) = self.canonical_key(key, false) else {
            return false;
        };
        let Some(d) = self.map_data(o) else {
            return false;
        };
        let Some(i) = d.index.remove(&k) else {
            return false;
        };
        if let Some(e) = d.entries.get_mut(i as usize) {
            *e = None;
        }
        if d.entries.len() > 16 && d.live() * 2 < d.entries.len() {
            self.coll_compact(o);
        }
        true
    }

    fn coll_clear(&mut self, o: ObjRef) {
        if let Some(d) = self.map_data(o) {
            for e in d.entries.iter_mut() {
                *e = None;
            }
            d.index.clear();
        }
        self.coll_compact(o);
    }

    /// Drop the holes and move every registered iterator to the same logical position.
    fn coll_compact(&mut self, o: ObjRef) {
        let Some(d) = self.map_data(o) else {
            return;
        };
        // new_pos[i] = live entries before old index i.
        let mut new_pos = Vec::with_capacity(d.entries.len() + 1);
        let mut n = 0u32;
        for e in &d.entries {
            new_pos.push(n);
            if e.is_some() {
                n += 1;
            }
        }
        new_pos.push(n);
        let old = std::mem::take(&mut d.entries);
        d.entries = old.into_iter().flatten().map(Some).collect();
        d.index.clear();
        for (i, e) in d.entries.iter().enumerate() {
            if let Some((k, _)) = e {
                d.index.insert(*k, i as u32);
            }
        }
        let iters = d.iters.clone();
        for it in iters {
            if let Some(ObjClass::MapIter { map, pos, .. }) =
                self.heap.obj_mut(it).map(|x| &mut x.class)
            {
                if *map == Some(o) {
                    let p = (*pos as usize).min(new_pos.len() - 1);
                    *pos = new_pos[p];
                }
            }
        }
    }

    fn coll_iterator(&mut self, o: ObjRef, kind: IterKind, set: bool) -> ObjRef {
        let proto = if set {
            self.intr.set_iter_proto
        } else {
            self.intr.map_iter_proto
        };
        let it = self.alloc_obj(
            Some(proto),
            ObjClass::MapIter {
                map: Some(o),
                pos: 0,
                kind,
            },
        );
        if let Some(d) = self.map_data(o) {
            d.iters.push(it);
        }
        self.heap.charge(4);
        it
    }

    /// Advance a `Map`/`Set` iterator: the next live entry, or `None` when exhausted.
    fn coll_iter_step(&mut self, it: ObjRef) -> Option<(Value, Value, IterKind)> {
        let (map, pos, kind) = match self.heap.obj(it).map(|x| &x.class) {
            Some(ObjClass::MapIter { map, pos, kind }) => (*map, *pos, *kind),
            _ => return None,
        };
        let m = map?;
        let mut p = pos as usize;
        let found = {
            let d = self.map_data(m)?;
            loop {
                match d.entries.get(p) {
                    None => break None,
                    Some(Some(e)) => break Some(*e),
                    Some(None) => p += 1,
                }
            }
        };
        match found {
            Some((k, v)) => {
                if let Some(ObjClass::MapIter { pos, .. }) =
                    self.heap.obj_mut(it).map(|x| &mut x.class)
                {
                    *pos = p as u32 + 1;
                }
                Some((k, v, kind))
            }
            None => {
                if let Some(ObjClass::MapIter { map, .. }) =
                    self.heap.obj_mut(it).map(|x| &mut x.class)
                {
                    *map = None;
                }
                if let Some(d) = self.map_data(m) {
                    d.iters.retain(|&x| x != it);
                }
                None
            }
        }
    }

    fn new_coll(&mut self, nt: Value, set: bool) -> JsResult<ObjRef> {
        let fallback = if set {
            self.intr.set_proto
        } else {
            self.intr.map_proto
        };
        let proto = self.proto_from_ctor(nt, fallback)?;
        let data = Box::<MapData>::default();
        let class = if set {
            ObjClass::Set(data)
        } else {
            ObjClass::Map(data)
        };
        Ok(self.alloc_obj(Some(proto), class))
    }

    /// Feed an iterable to `adder` (the constructor's `set`/`add`): one argument per item,
    /// or the `[key, value]` pair of each item for maps.
    fn add_entries_from_iterable(
        &mut self,
        target: ObjRef,
        iterable: Value,
        adder_name: &str,
        pairs: bool,
    ) -> JsResult<()> {
        let k = self.key(adder_name);
        let adder = self.get(target, k)?;
        if !self.is_callable(adder) {
            return Err(self.type_error(&format!("'{adder_name}' is not a function")));
        }
        let (it, next) = self.get_iterator(iterable)?;
        loop {
            self.check_native_tick()?;
            let Some(item) = self.iterator_step(it, next)? else {
                return Ok(());
            };
            let r = if pairs {
                match item.as_object() {
                    None => Err(self.type_error("Iterator value is not an entry object")),
                    Some(io) => self.get(io, PropKey::Index(0)).and_then(|key| {
                        let v = self.get(io, PropKey::Index(1))?;
                        self.call(adder, Value::object(target), &[key, v])
                    }),
                }
            } else {
                self.call(adder, Value::object(target), &[item])
            };
            if let Err(e) = r {
                if let Abrupt::Throw(_) = e {
                    self.iterator_close_quiet(it)?;
                }
                return Err(e);
            }
        }
    }

    fn for_each(&mut self, ci: &CallInfo, which: Coll) -> JsResult<Value> {
        let o = self.this_coll(ci.this, which, "forEach")?;
        let f = self.callable_arg(ci, 0)?;
        let this_arg = self.arg(ci, 1);
        let it = self.coll_iterator(o, IterKind::Entries, which == Coll::Set);
        while let Some((k, v, _)) = self.coll_iter_step(it) {
            self.call(f, this_arg, &[v, k, Value::object(o)])?;
        }
        Ok(Value::UNDEFINED)
    }

    fn weak_data(&mut self, this: Value, set: bool, method: &str) -> JsResult<ObjRef> {
        let ok = this
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| match &o.class {
                ObjClass::WeakMap(_) => !set,
                ObjClass::WeakSet(_) => set,
                _ => false,
            });
        match this.as_object() {
            Some(o) if ok => Ok(o),
            _ => {
                let n = if set { "WeakSet" } else { "WeakMap" };
                Err(self.type_error(&format!(
                    "Method {n}.prototype.{method} called on incompatible receiver"
                )))
            }
        }
    }
}

// ---- Map ----

fn map_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor Map requires 'new'"));
    }
    let m = rt.new_coll(ci.new_target, false)?;
    let iterable = rt.arg(ci, 0);
    if !iterable.is_nullish() {
        rt.add_entries_from_iterable(m, iterable, "set", true)?;
    }
    Ok(Value::object(m))
}

fn map_get(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "get")?;
    let k = rt.arg(ci, 0);
    Ok(rt.coll_get(o, k).unwrap_or(Value::UNDEFINED))
}

fn map_set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "set")?;
    let k = rt.arg(ci, 0);
    let v = rt.arg(ci, 1);
    rt.coll_set(o, k, v);
    Ok(ci.this)
}

fn map_has(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "has")?;
    let k = rt.arg(ci, 0);
    Ok(Value::bool(rt.coll_find(o, k).is_some()))
}

fn map_delete(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "delete")?;
    let k = rt.arg(ci, 0);
    Ok(Value::bool(rt.coll_delete(o, k)))
}

fn map_clear(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "clear")?;
    rt.coll_clear(o);
    Ok(Value::UNDEFINED)
}

fn map_size(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, "size")?;
    let n = rt.map_data(o).map_or(0, |d| d.live());
    Ok(Value::number(n as f64))
}

fn map_for_each(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    rt.for_each(ci, Coll::Map)
}

fn map_iter(rt: &mut Runtime, ci: &CallInfo, kind: IterKind, method: &str) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Map, method)?;
    Ok(Value::object(rt.coll_iterator(o, kind, false)))
}

fn map_keys(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    map_iter(rt, ci, IterKind::Keys, "keys")
}

fn map_values(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    map_iter(rt, ci, IterKind::Values, "values")
}

fn map_entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    map_iter(rt, ci, IterKind::Entries, "entries")
}

// ---- Set ----

fn set_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor Set requires 'new'"));
    }
    let s = rt.new_coll(ci.new_target, true)?;
    let iterable = rt.arg(ci, 0);
    if !iterable.is_nullish() {
        rt.add_entries_from_iterable(s, iterable, "add", false)?;
    }
    Ok(Value::object(s))
}

fn set_add(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "add")?;
    let k = rt.arg(ci, 0);
    if rt.coll_find(o, k).is_none() {
        let k = if k.as_number() == Some(0.0) {
            Value::number(0.0)
        } else {
            k
        };
        rt.coll_set(o, k, k);
    }
    Ok(ci.this)
}

fn set_has(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "has")?;
    let k = rt.arg(ci, 0);
    Ok(Value::bool(rt.coll_find(o, k).is_some()))
}

fn set_delete(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "delete")?;
    let k = rt.arg(ci, 0);
    Ok(Value::bool(rt.coll_delete(o, k)))
}

fn set_clear(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "clear")?;
    rt.coll_clear(o);
    Ok(Value::UNDEFINED)
}

fn set_size(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "size")?;
    let n = rt.map_data(o).map_or(0, |d| d.live());
    Ok(Value::number(n as f64))
}

fn set_for_each(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    rt.for_each(ci, Coll::Set)
}

fn set_values(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "values")?;
    Ok(Value::object(rt.coll_iterator(o, IterKind::Values, true)))
}

fn set_entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.this_coll(ci.this, Coll::Set, "entries")?;
    Ok(Value::object(rt.coll_iterator(o, IterKind::Entries, true)))
}

// ---- iterators ----

fn iter_next(rt: &mut Runtime, ci: &CallInfo, set: bool) -> JsResult<Value> {
    let proto_ok = ci
        .this
        .as_object()
        .and_then(|o| rt.heap.obj(o))
        .is_some_and(|o| {
            matches!(o.class, ObjClass::MapIter { .. })
                && o.proto
                    == Some(if set {
                        rt.intr.set_iter_proto
                    } else {
                        rt.intr.map_iter_proto
                    })
        });
    let Some(it) = ci.this.as_object().filter(|_| proto_ok) else {
        return Err(rt.type_error("next called on incompatible receiver"));
    };
    match rt.coll_iter_step(it) {
        None => Ok(rt.iter_result(Value::UNDEFINED, true)),
        Some((k, v, kind)) => {
            let r = match kind {
                IterKind::Keys => k,
                IterKind::Values => v,
                IterKind::Entries => {
                    let a = rt.new_array(vec![k, v]);
                    Value::object(a)
                }
            };
            Ok(rt.iter_result(r, false))
        }
    }
}

fn map_iter_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iter_next(rt, ci, false)
}

fn set_iter_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    iter_next(rt, ci, true)
}

// ---- WeakMap / WeakSet ----

fn weak_ctor(rt: &mut Runtime, ci: &CallInfo, set: bool) -> JsResult<Value> {
    let name = if set { "WeakSet" } else { "WeakMap" };
    if ci.new_target.is_undefined() {
        return Err(rt.type_error(&format!("Constructor {name} requires 'new'")));
    }
    let fallback = if set {
        rt.intr.weakset_proto
    } else {
        rt.intr.weakmap_proto
    };
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let class = if set {
        ObjClass::WeakSet(Box::default())
    } else {
        ObjClass::WeakMap(Box::default())
    };
    let o = rt.alloc_obj(Some(proto), class);
    let iterable = rt.arg(ci, 0);
    if !iterable.is_nullish() {
        let adder = if set { "add" } else { "set" };
        rt.add_entries_from_iterable(o, iterable, adder, !set)?;
    }
    Ok(Value::object(o))
}

fn weakmap_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    weak_ctor(rt, ci, false)
}

fn weakset_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    weak_ctor(rt, ci, true)
}

fn weak_key(v: Value) -> Option<u32> {
    v.as_object().map(|o| o.0)
}

fn weakmap_get(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, false, "get")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Ok(Value::UNDEFINED);
    };
    Ok(match rt.heap.obj(o).map(|x| &x.class) {
        Some(ObjClass::WeakMap(m)) => m.get(&k).copied().unwrap_or(Value::UNDEFINED),
        _ => Value::UNDEFINED,
    })
}

fn weakmap_set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, false, "set")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Err(rt.type_error("Invalid value used as weak map key"));
    };
    let v = rt.arg(ci, 1);
    if let Some(ObjClass::WeakMap(m)) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
        m.insert(k, v);
    }
    rt.heap.charge(24);
    Ok(ci.this)
}

fn weakmap_has(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, false, "has")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Ok(Value::FALSE);
    };
    Ok(Value::bool(matches!(rt.heap.obj(o).map(|x| &x.class),
        Some(ObjClass::WeakMap(m)) if m.contains_key(&k))))
}

fn weakmap_delete(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, false, "delete")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Ok(Value::FALSE);
    };
    Ok(Value::bool(
        match rt.heap.obj_mut(o).map(|x| &mut x.class) {
            Some(ObjClass::WeakMap(m)) => m.remove(&k).is_some(),
            _ => false,
        },
    ))
}

fn weakset_add(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, true, "add")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Err(rt.type_error("Invalid value used in weak set"));
    };
    if let Some(ObjClass::WeakSet(s)) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
        s.insert(k);
    }
    rt.heap.charge(16);
    Ok(ci.this)
}

fn weakset_has(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, true, "has")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Ok(Value::FALSE);
    };
    Ok(Value::bool(matches!(rt.heap.obj(o).map(|x| &x.class),
        Some(ObjClass::WeakSet(s)) if s.contains(&k))))
}

fn weakset_delete(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.weak_data(ci.this, true, "delete")?;
    let Some(k) = weak_key(rt.arg(ci, 0)) else {
        return Ok(Value::FALSE);
    };
    Ok(Value::bool(
        match rt.heap.obj_mut(o).map(|x| &mut x.class) {
            Some(ObjClass::WeakSet(s)) => s.remove(&k),
            _ => false,
        },
    ))
}
