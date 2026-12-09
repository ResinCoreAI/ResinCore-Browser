//! Monomorphic inline caches of `GetProp`/`SetProp` (phase-4 design §5.2, §8.2).
//!
//! Each site has one [`Ic`] in its [`Code`](super::bytecode::Code). A hit compares shape ids
//! and object indices and reads or writes an entry position: no key is hashed or searched.
//! A miss takes the ordinary path and then refills the cache.
//!
//! Caches only cover cases whose semantics are fully described by shapes: string keys other
//! than `length` on objects whose `[[Get]]`/`[[Set]]` for such keys are the ordinary ones
//! (no proxies, typed arrays or module namespaces anywhere on the checked chain), data
//! properties only (getters and setters take the slow path), and for adds, an extensible
//! receiver whose whole prototype chain is known to lack the key. Prototype changes are
//! caught because every hit re-checks each prototype link it relies on.

use super::bytecode::{IC_DEPTH, Ic, NO_IC};
use super::heap::{DICT_SHAPE, ObjClass, Object, PROP_BYTES, Prop, PropKey, Slot, WEC, WRITABLE};
use super::runtime::Runtime;
use super::value::{CodeRef, ObjRef, Value};

/// Whether `[[Get]]`/`[[Set]]`/`[[DefineOwnProperty]]` of `o` for a string key other than
/// `length` are the ordinary ones on its property map.
#[inline]
fn cacheable(o: &Object) -> bool {
    !matches!(
        o.class,
        ObjClass::Proxy { .. } | ObjClass::TypedArray(_) | ObjClass::ModuleNamespace(_)
    )
}

impl Runtime {
    #[inline]
    fn ic_entry(&self, code: CodeRef, ic: u16) -> Ic {
        if ic == NO_IC {
            return Ic::Empty;
        }
        self.heap
            .code(code)
            .and_then(|c| c.ics.get(ic as usize).copied())
            .unwrap_or_default()
    }

    fn ic_store(&mut self, code: CodeRef, ic: u16, e: Ic) {
        if ic == NO_IC {
            return;
        }
        if let Some(slot) = self
            .heap
            .codes
            .get_mut(code.0)
            .and_then(|c| c.ics.get_mut(ic as usize))
        {
            *slot = e;
        }
    }

    /// Whether the keys of a site can be cached at all.
    fn ic_key_ok(&self, ic: u16, key: PropKey) -> bool {
        ic != NO_IC && matches!(key, PropKey::Str(_)) && key != self.len_key()
    }

    /// Check that following prototypes from `cur` meets exactly the objects of `chain`
    /// with their recorded shapes; returns the prototype after the last one.
    #[inline]
    fn ic_chain_ok(&self, mut cur: Option<ObjRef>, chain: &[(u32, u32)]) -> Option<Option<ObjRef>> {
        for &(o, s) in chain {
            let r = cur?;
            if r.0 != o {
                return None;
            }
            let obj = self.heap.obj(r)?;
            if obj.props.shape() != s || !cacheable(obj) {
                return None;
            }
            cur = obj.proto;
        }
        Some(cur)
    }

    /// `GetProp` cache hit: the value, or `None` on a miss.
    #[inline]
    pub(crate) fn ic_get(&self, code: CodeRef, ic: u16, r: ObjRef) -> Option<Value> {
        match self.ic_entry(code, ic) {
            Ic::Own { shape, slot } => {
                let obj = self.heap.obj(r)?;
                if obj.props.shape() != shape || !cacheable(obj) {
                    return None;
                }
                obj.props.slot_value(slot)
            }
            Ic::Proto {
                shape,
                chain,
                depth,
                slot,
            } => {
                let obj = self.heap.obj(r)?;
                if obj.props.shape() != shape || !cacheable(obj) {
                    return None;
                }
                let chain = chain.get(..depth as usize)?;
                self.ic_chain_ok(obj.proto, chain)?;
                let &(h, _) = chain.last()?;
                self.heap.obj(ObjRef(h))?.props.slot_value(slot)
            }
            Ic::Empty | Ic::Add { .. } | Ic::Global { .. } => None,
        }
    }

    /// `GetProp` cache miss: look `key` up along a cacheable chain without side effects.
    /// When it resolves to a data property, fill the cache and return the value (the same
    /// value `[[Get]]` returns); otherwise `None` and the caller takes the ordinary path.
    pub(crate) fn ic_get_fill(
        &mut self,
        code: CodeRef,
        ic: u16,
        r: ObjRef,
        key: PropKey,
    ) -> Option<Value> {
        if !self.ic_key_ok(ic, key) {
            return None;
        }
        let (entry, v) = self.ic_get_lookup(r, key)?;
        self.ic_store(code, ic, entry);
        Some(v)
    }

    fn ic_get_lookup(&self, r: ObjRef, key: PropKey) -> Option<(Ic, Value)> {
        let obj = self.heap.obj(r)?;
        let shape = obj.props.shape();
        if shape == DICT_SHAPE || !cacheable(obj) {
            return None;
        }
        if let Some(i) = obj.props.find(key) {
            let slot = u32::try_from(i).ok()?;
            let v = obj.props.slot_value(slot)?;
            return Some((Ic::Own { shape, slot }, v));
        }
        let mut chain = [(0u32, 0u32); IC_DEPTH];
        let mut cur = obj.proto;
        for (d, link) in chain.iter_mut().enumerate() {
            let p = cur?;
            let po = self.heap.obj(p)?;
            let ps = po.props.shape();
            if ps == DICT_SHAPE || !cacheable(po) {
                return None;
            }
            *link = (p.0, ps);
            if let Some(i) = po.props.find(key) {
                let slot = u32::try_from(i).ok()?;
                let v = po.props.slot_value(slot)?;
                let entry = Ic::Proto {
                    shape,
                    chain,
                    depth: (d + 1) as u8,
                    slot,
                };
                return Some((entry, v));
            }
            cur = po.proto;
        }
        None
    }

    /// `SetProp` cache hit on receiver `r` (which is also the `[[Set]]` receiver): whether
    /// the store was done.
    #[inline]
    pub(crate) fn ic_set(&mut self, code: CodeRef, ic: u16, r: ObjRef, v: Value) -> bool {
        match self.ic_entry(code, ic) {
            Ic::Own { shape, slot } => {
                let Some(obj) = self.heap.obj_mut(r) else {
                    return false;
                };
                if obj.props.shape() != shape || !cacheable(obj) {
                    return false;
                }
                match obj.props.slot_value_mut(slot) {
                    Some(cell) => {
                        *cell = v;
                        true
                    }
                    None => false,
                }
            }
            Ic::Add {
                from,
                to,
                chain,
                depth,
            } => {
                let Some(obj) = self.heap.obj(r) else {
                    return false;
                };
                if obj.props.shape() != from || !obj.extensible || !cacheable(obj) {
                    return false;
                }
                let Some(chain) = chain.get(..depth as usize) else {
                    return false;
                };
                // The whole prototype chain, ending in null, must be as recorded.
                if self.ic_chain_ok(obj.proto, chain) != Some(None) {
                    return false;
                }
                let Some(key) = self.heap.shapes.node_key(to) else {
                    return false;
                };
                self.heap.charge(PROP_BYTES);
                let Some(obj) = self.heap.obj_mut(r) else {
                    return false;
                };
                obj.props.push_shaped(key, Prop::data(v, WEC), to);
                #[cfg(debug_assertions)]
                debug_assert!(
                    self.heap
                        .obj(r)
                        .is_some_and(|o| o.props.shape_consistent(&self.heap.shapes))
                );
                true
            }
            Ic::Empty | Ic::Proto { .. } | Ic::Global { .. } => false,
        }
    }

    /// The global object's own data property that a `GetGlobal`/`SetGlobal` cache points
    /// at: its entry index, flags and value, if the cache still holds.
    #[inline]
    fn ic_global_entry(&self, code: CodeRef, ic: u16, name: u32) -> Option<(u32, u8, Value)> {
        let Ic::Global { slot, lex } = self.ic_entry(code, ic) else {
            return None;
        };
        if self.global_lex.len() != lex as usize {
            return None;
        }
        // The site's name is an interned constant (checked when filling), so it is the key.
        let n = self.const_value(code, name).as_string()?;
        let g = self.heap.obj(self.intr.global)?;
        match g.props.entries().get(slot as usize) {
            Some((
                k,
                Prop {
                    slot: Slot::Data(v),
                    flags,
                },
            )) if *k == PropKey::Str(n) => Some((slot, *flags, *v)),
            _ => None,
        }
    }

    /// `GetGlobal` cache hit.
    #[inline]
    pub(crate) fn ic_global_get(&self, code: CodeRef, ic: u16, name: u32) -> Option<Value> {
        self.ic_global_entry(code, ic, name).map(|(_, _, v)| v)
    }

    /// `SetGlobal` cache hit: whether the store was done.
    #[inline]
    pub(crate) fn ic_global_set(&mut self, code: CodeRef, ic: u16, name: u32, v: Value) -> bool {
        let Some((slot, flags, _)) = self.ic_global_entry(code, ic, name) else {
            return false;
        };
        if flags & WRITABLE == 0 {
            return false;
        }
        let g = self.intr.global;
        match self
            .heap
            .obj_mut(g)
            .and_then(|o| o.props.slot_value_mut(slot))
        {
            Some(cell) => {
                *cell = v;
                true
            }
            None => false,
        }
    }

    /// After an uncached `GetGlobal`/`SetGlobal`: cache the global object's own data
    /// property of that name (writable, for a store) unless a lexical binding shadows it.
    pub(crate) fn ic_global_fill(&mut self, code: CodeRef, ic: u16, name: u32, store: bool) {
        if ic == NO_IC {
            return;
        }
        let Some(n) = self.const_value(code, name).as_string() else {
            return;
        };
        // Only an interned, non-index name is its own key (and the code keeps it alive).
        if !self.heap.strings.get(n.0).is_some_and(|s| s.interned) {
            return;
        }
        let key = self.str_key(n);
        if key != PropKey::Str(n) || self.global_lex.contains_key(&n) {
            return;
        }
        let Ok(lex) = u32::try_from(self.global_lex.len()) else {
            return;
        };
        let Some(g) = self.heap.obj(self.intr.global) else {
            return;
        };
        let Some(i) = g.props.find(key) else {
            return;
        };
        let Some((_, p)) = g.props.entries().get(i) else {
            return;
        };
        let ok = if store {
            p.is_writable_data()
        } else {
            matches!(p.slot, Slot::Data(_))
        };
        if let (true, Ok(slot)) = (ok, u32::try_from(i)) {
            self.ic_store(code, ic, Ic::Global { slot, lex });
        }
    }

    /// State of `r` before an uncached `SetProp` (for [`Runtime::ic_set_fill`]).
    pub(crate) fn ic_set_before(&self, ic: u16, r: ObjRef) -> Option<(u32, usize)> {
        if ic == NO_IC {
            return None;
        }
        let obj = self.heap.obj(r)?;
        Some((obj.props.shape(), obj.props.entries().len()))
    }

    /// After an uncached `SetProp` of `key` on `r`: cache the add transition it made, or
    /// the own writable data property it now writes.
    pub(crate) fn ic_set_fill(
        &mut self,
        code: CodeRef,
        ic: u16,
        r: ObjRef,
        key: PropKey,
        before: (u32, usize),
    ) {
        if !self.ic_key_ok(ic, key) {
            return;
        }
        if let Some(e) = self.ic_set_lookup(r, key, before) {
            self.ic_store(code, ic, e);
        }
    }

    fn ic_set_lookup(&self, r: ObjRef, key: PropKey, before: (u32, usize)) -> Option<Ic> {
        let obj = self.heap.obj(r)?;
        let shape = obj.props.shape();
        if shape == DICT_SHAPE || !cacheable(obj) {
            return None;
        }
        let (from, len) = before;
        if from != DICT_SHAPE
            && obj.props.entries().len() == len.saturating_add(1)
            && self.heap.shapes.existing_child(from, key) == Some(shape)
        {
            // The store added `key` as a plain data property. Record the prototype chain
            // as it is now; every object on it must lack the key.
            let mut chain = [(0u32, 0u32); IC_DEPTH];
            let mut cur = obj.proto;
            let mut depth = 0usize;
            let mut complete = false;
            for link in chain.iter_mut() {
                let Some(p) = cur else {
                    complete = true;
                    break;
                };
                let po = self.heap.obj(p)?;
                let ps = po.props.shape();
                if ps == DICT_SHAPE || !cacheable(po) || po.props.find(key).is_some() {
                    complete = false;
                    break;
                }
                *link = (p.0, ps);
                depth += 1;
                cur = po.proto;
            }
            if !complete && cur.is_none() && depth == IC_DEPTH {
                complete = true;
            }
            if complete {
                return Some(Ic::Add {
                    from,
                    to: shape,
                    chain,
                    depth: depth as u8,
                });
            }
        }
        let i = obj.props.find(key)?;
        let slot = u32::try_from(i).ok()?;
        let (_, p) = obj.props.entries().get(i)?;
        if p.is_writable_data() {
            return Some(Ic::Own { shape, slot });
        }
        None
    }
}
