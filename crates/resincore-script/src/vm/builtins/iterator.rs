//! `%IteratorPrototype%`, `%ArrayIteratorPrototype%` and `%StringIteratorPrototype%`.

use crate::vm::heap::{CONFIGURABLE, IterKind, ObjClass, PropKey};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::Value;

pub(crate) fn init(rt: &mut Runtime) {
    let ip = rt.intr.iterator_proto;
    let si = rt.names.sym_iterator;
    rt.define_method_sym(ip, si, "[Symbol.iterator]", 0, iterator_self);
    let aip = rt.intr.array_iter_proto;
    rt.define_method(aip, "next", 0, array_iter_next);
    let tag = rt.names.sym_to_string_tag;
    let t = rt.new_str("Array Iterator");
    rt.put(aip, PropKey::Sym(tag), t, CONFIGURABLE);
    let sip = rt.intr.string_iter_proto;
    rt.define_method(sip, "next", 0, string_iter_next);
    let t = rt.new_str("String Iterator");
    rt.put(sip, PropKey::Sym(tag), t, CONFIGURABLE);
}

fn iterator_self(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

impl Runtime {
    /// Is `f` the builtin `%ArrayIteratorPrototype%.next`?
    pub(crate) fn is_builtin_array_iter_next(&self, f: Value) -> bool {
        f.as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| match &o.class {
                ObjClass::Native(n) => std::ptr::fn_addr_eq(n.f, array_iter_next as NativeFn),
                _ => false,
            })
    }

    /// `CreateArrayIterator`.
    pub(crate) fn create_array_iterator(&mut self, target: Value, kind: IterKind) -> Value {
        let p = self.intr.array_iter_proto;
        let o = self.alloc_obj(
            Some(p),
            ObjClass::ArrayIter {
                target,
                index: 0,
                kind,
                done: false,
            },
        );
        Value::object(o)
    }
}

fn array_iter_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("next called on incompatible receiver"));
    };
    let (target, index, kind, done) = match rt.heap.obj(o).map(|x| &x.class) {
        Some(ObjClass::ArrayIter {
            target,
            index,
            kind,
            done,
        }) => (*target, *index, *kind, *done),
        _ => return Err(rt.type_error("next called on incompatible receiver")),
    };
    if done {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    let Some(t) = target.as_object() else {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    };
    let len = match rt.ta_data(t) {
        Some(ta) => {
            if rt.is_detached(ta.buffer) {
                return Err(rt.type_error("Cannot iterate a typed array whose buffer is detached"));
            }
            ta.length as f64
        }
        None => rt.length_of(t)?,
    };
    if index as f64 >= len {
        if let Some(ObjClass::ArrayIter { done, .. }) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
            *done = true;
        }
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    if let Some(ObjClass::ArrayIter { index: i, .. }) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
        *i = index.saturating_add(1);
    }
    let v = match kind {
        IterKind::Keys => Value::number(index as f64),
        IterKind::Values => rt.get(t, PropKey::Index(index))?,
        IterKind::Entries => {
            let v = rt.get(t, PropKey::Index(index))?;
            let a = rt.new_array(vec![Value::number(index as f64), v]);
            Value::object(a)
        }
    };
    Ok(rt.iter_result(v, false))
}

fn string_iter_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("next called on incompatible receiver"));
    };
    let (s, pos, done) = match rt.heap.obj(o).map(|x| &x.class) {
        Some(ObjClass::StringIter { s, pos, done }) => (*s, *pos, *done),
        _ => return Err(rt.type_error("next called on incompatible receiver")),
    };
    let units = rt.heap.str_units(s);
    if done || pos as usize >= units.len() {
        if let Some(ObjClass::StringIter { done, .. }) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
            *done = true;
        }
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    let a = units.get(pos as usize).copied().unwrap_or(0);
    let mut n = 1;
    if (0xD800..0xDC00).contains(&a) {
        if let Some(&b) = units.get(pos as usize + 1) {
            if (0xDC00..0xE000).contains(&b) {
                n = 2;
            }
        }
    }
    let piece: Vec<u16> = units
        .get(pos as usize..pos as usize + n)
        .map(<[u16]>::to_vec)
        .unwrap_or_default();
    if let Some(ObjClass::StringIter { pos: p, .. }) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
        *p = pos + n as u32;
    }
    let r = rt.heap.intern(&piece);
    Ok(rt.iter_result(Value::string(r), false))
}
