//! Mark-sweep collector (phase-4 design §7): precise, stop-the-world, non-moving, iterative.

use super::heap::{Env, ObjClass, PropKey, Slot};
use super::runtime::{MIN_GC_THRESHOLD, Runtime};
use super::value::{CodeRef, EnvRef, Kind, Value};

#[derive(Clone, Copy)]
enum Cell {
    Obj(u32),
    Str(u32),
    Sym(u32),
    Env(u32),
    Code(u32),
}

struct Marker {
    work: Vec<Cell>,
}

impl Marker {
    #[inline]
    fn value(&mut self, v: Value) {
        match v.kind() {
            Kind::Object(o) => self.work.push(Cell::Obj(o.0)),
            Kind::String(s) => self.work.push(Cell::Str(s.0)),
            Kind::Symbol(s) => self.work.push(Cell::Sym(s.0)),
            _ => {}
        }
    }

    #[inline]
    fn key(&mut self, k: PropKey) {
        match k {
            PropKey::Str(s) => self.work.push(Cell::Str(s.0)),
            PropKey::Sym(s) => self.work.push(Cell::Sym(s.0)),
            PropKey::Index(_) => {}
        }
    }

    fn env(&mut self, e: Option<EnvRef>) {
        if let Some(e) = e {
            self.work.push(Cell::Env(e.0));
        }
    }

    fn code(&mut self, c: CodeRef) {
        self.work.push(Cell::Code(c.0));
    }
}

/// Collect garbage.
pub(crate) fn collect(rt: &mut Runtime) {
    let mut m = Marker { work: Vec::new() };
    // Roots.
    for &v in &rt.stack {
        m.value(v);
    }
    for &v in &rt.scope_roots {
        m.value(v);
    }
    for f in &rt.frames {
        m.code(f.code);
        m.env(f.env);
        m.value(f.this);
        m.value(f.new_target);
        m.value(f.callee);
    }
    for s in rt.names.all_strings() {
        m.work.push(Cell::Str(s.0));
    }
    for s in rt.names.all_symbols() {
        m.work.push(Cell::Sym(s.0));
    }
    for o in rt.intr.all() {
        m.work.push(Cell::Obj(o.0));
    }
    for (k, (v, _)) in &rt.global_lex {
        m.work.push(Cell::Str(k.0));
        m.value(*v);
    }
    for (k, s) in &rt.symbol_registry {
        m.work.push(Cell::Str(k.0));
        m.work.push(Cell::Sym(s.0));
    }
    // Clear marks.
    let heap = &mut rt.heap;
    heap.objects.marks.iter_mut().for_each(|b| *b = false);
    heap.strings.marks.iter_mut().for_each(|b| *b = false);
    heap.symbols.marks.iter_mut().for_each(|b| *b = false);
    heap.envs.marks.iter_mut().for_each(|b| *b = false);
    heap.codes.marks.iter_mut().for_each(|b| *b = false);
    // Mark.
    while let Some(c) = m.work.pop() {
        match c {
            Cell::Str(i) => {
                if let Some(b) = heap.strings.marks.get_mut(i as usize) {
                    *b = true;
                }
            }
            Cell::Sym(i) => {
                let Some(b) = heap.symbols.marks.get_mut(i as usize) else {
                    continue;
                };
                if *b {
                    continue;
                }
                *b = true;
                if let Some(s) = heap.symbols.get(i) {
                    m.value(s.description);
                }
            }
            Cell::Code(i) => {
                let Some(b) = heap.codes.marks.get_mut(i as usize) else {
                    continue;
                };
                if *b {
                    continue;
                }
                *b = true;
                if let Some(c) = heap.codes.get(i) {
                    for &v in &c.consts {
                        m.value(v);
                    }
                    for &v in &c.template_cache {
                        m.value(v);
                    }
                    for &ch in &c.children {
                        m.code(ch);
                    }
                    m.value(c.name);
                    for sd in &c.scopes {
                        for s in &sd.slots {
                            m.work.push(Cell::Str(s.name.0));
                        }
                    }
                }
            }
            Cell::Env(i) => {
                let Some(b) = heap.envs.marks.get_mut(i as usize) else {
                    continue;
                };
                if *b {
                    continue;
                }
                *b = true;
                match heap.envs.get(i) {
                    Some(Env::Decl {
                        parent,
                        slots,
                        desc,
                        extra,
                    }) => {
                        m.env(*parent);
                        for &v in slots {
                            m.value(v);
                        }
                        if let Some(d) = desc {
                            m.code(d.code);
                        }
                        for (n, v) in extra {
                            m.work.push(Cell::Str(n.0));
                            m.value(*v);
                        }
                    }
                    Some(Env::Object { parent, obj, .. }) => {
                        m.env(*parent);
                        m.work.push(Cell::Obj(obj.0));
                    }
                    None => {}
                }
            }
            Cell::Obj(i) => {
                let Some(b) = heap.objects.marks.get_mut(i as usize) else {
                    continue;
                };
                if *b {
                    continue;
                }
                *b = true;
                let Some(o) = heap.objects.get(i) else {
                    continue;
                };
                if let Some(p) = o.proto {
                    m.work.push(Cell::Obj(p.0));
                }
                for (k, p) in &o.props.entries {
                    m.key(*k);
                    match p.slot {
                        Slot::Data(v) => m.value(v),
                        Slot::Accessor(g, s) => {
                            m.value(g);
                            m.value(s);
                        }
                    }
                }
                match &o.class {
                    ObjClass::Array { dense, .. } => {
                        for &v in dense {
                            m.value(v);
                        }
                    }
                    ObjClass::Closure(c) => {
                        m.code(c.code);
                        m.env(c.env);
                        if let Some(h) = c.home {
                            m.work.push(Cell::Obj(h.0));
                        }
                        m.value(c.this_value);
                    }
                    ObjClass::Native(n) => m.value(n.data),
                    ObjClass::Bound { target, this, args } => {
                        m.work.push(Cell::Obj(target.0));
                        m.value(*this);
                        for &v in args.iter() {
                            m.value(v);
                        }
                    }
                    ObjClass::String(s) => m.work.push(Cell::Str(s.0)),
                    ObjClass::Symbol(s) => m.work.push(Cell::Sym(s.0)),
                    ObjClass::ArrayIter { target, .. } => m.value(*target),
                    ObjClass::StringIter { s, .. } => m.work.push(Cell::Str(s.0)),
                    ObjClass::ForIn { keys, obj, .. } => {
                        for &v in keys {
                            m.value(v);
                        }
                        m.value(*obj);
                    }
                    ObjClass::RegExp { source, flags } => {
                        m.work.push(Cell::Str(source.0));
                        m.work.push(Cell::Str(flags.0));
                    }
                    ObjClass::Ordinary
                    | ObjClass::Error
                    | ObjClass::Boolean(_)
                    | ObjClass::Number(_)
                    | ObjClass::Arguments { env: None, .. } => {}
                    ObjClass::Arguments { env: Some(e), .. } => m.work.push(Cell::Env(e.0)),
                }
            }
        }
    }
    // Sweep.
    let mut bytes = 0usize;
    for i in 0..heap.objects.slots.len() {
        let marked = heap.objects.marks.get(i).copied().unwrap_or(false);
        if marked {
            if let Some(o) = heap.objects.get(i as u32) {
                bytes += super::heap::OBJECT_BYTES
                    + o.props.entries.capacity() * super::heap::PROP_BYTES;
                if let ObjClass::Array { dense, .. } = &o.class {
                    bytes += dense.capacity() * 8;
                }
            }
        } else {
            heap.objects.release(i as u32);
        }
    }
    for i in 0..heap.strings.slots.len() {
        let marked = heap.strings.marks.get(i).copied().unwrap_or(false);
        if marked {
            if let Some(s) = heap.strings.get(i as u32) {
                bytes += 32 + s.units.len() * 2;
                if s.interned {
                    bytes += 48 + s.units.len() * 2;
                }
            }
        } else if let Some(s) = heap.strings.release(i as u32) {
            if s.interned {
                heap.interned.remove(&*s.units);
            }
        }
    }
    for i in 0..heap.symbols.slots.len() {
        if heap.symbols.marks.get(i).copied().unwrap_or(false) {
            bytes += 32;
        } else {
            heap.symbols.release(i as u32);
        }
    }
    for i in 0..heap.envs.slots.len() {
        if heap.envs.marks.get(i).copied().unwrap_or(false) {
            if let Some(Env::Decl { slots, .. }) = heap.envs.get(i as u32) {
                bytes += 48 + slots.len() * 8;
            } else {
                bytes += 48;
            }
        } else {
            heap.envs.release(i as u32);
        }
    }
    for i in 0..heap.codes.slots.len() {
        if heap.codes.marks.get(i).copied().unwrap_or(false) {
            if let Some(c) = heap.codes.get(i as u32) {
                bytes += c.approx_bytes();
            }
        } else {
            heap.codes.release(i as u32);
        }
    }
    heap.bytes = bytes + heap.interned.capacity() * 16;
    heap.since_gc = 0;
    rt.gc_threshold = MIN_GC_THRESHOLD.max(heap.bytes);
    rt.collections += 1;
}
