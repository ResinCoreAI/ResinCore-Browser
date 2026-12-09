//! Mark-sweep collector (phase-4 design §7): precise, stop-the-world, non-moving, iterative.

use super::heap::{Env, Handler, ObjClass, PropKey, Reaction, SavedFrame, Slot};
use super::jsstr::{STR_CELL_BYTES, StrData};
use super::runtime::{Job, MIN_GC_THRESHOLD, Runtime};
use super::value::{CodeRef, EnvRef, Kind, StrRef, Value};

#[derive(Clone, Copy)]
enum Cell {
    Obj(u32),
    Str(u32),
    Sym(u32),
    Env(u32),
    Code(u32),
    Big(u32),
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
            Kind::BigInt(b) => self.work.push(Cell::Big(b.0)),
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

    fn saved(&mut self, f: &SavedFrame) {
        self.code(f.code);
        self.env(f.env);
        for &v in &f.regs {
            self.value(v);
        }
        self.value(f.this);
        self.value(f.new_target);
        self.value(f.callee);
    }

    fn reaction(&mut self, r: &Reaction) {
        if let Some(c) = r.cap {
            self.value(c.promise);
            self.value(c.resolve);
            self.value(c.reject);
        }
        match r.handler {
            Handler::Js(v) => self.value(v),
            Handler::Await(o) | Handler::AsyncGenReturn(o) => self.work.push(Cell::Obj(o.0)),
            Handler::Unwrap(_) => {}
        }
    }
}

fn is_marked(heap: &super::heap::Heap, v: Value) -> bool {
    let get = |marks: &Vec<bool>, i: u32| marks.get(i as usize).copied().unwrap_or(false);
    match v.kind() {
        Kind::Object(o) => get(&heap.objects.marks, o.0),
        Kind::String(s) => get(&heap.strings.marks, s.0),
        Kind::Symbol(s) => get(&heap.symbols.marks, s.0),
        Kind::BigInt(b) => get(&heap.bigints.marks, b.0),
        _ => true,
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
        if let Some(g) = f.owner {
            m.work.push(Cell::Obj(g.0));
        }
    }
    for job in &rt.jobs {
        match job {
            Job::Reaction { reaction, arg, .. } => {
                m.reaction(reaction);
                m.value(*arg);
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                m.work.push(Cell::Obj(promise.0));
                m.value(*thenable);
                m.value(*then);
            }
            Job::Modules => {}
        }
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
    let (codes, envs, values, strings) = rt.modules.roots();
    for c in codes {
        m.code(c);
    }
    for e in envs {
        m.env(Some(e));
    }
    for v in values {
        m.value(v);
    }
    for s in strings {
        m.work.push(Cell::Str(s.0));
    }
    // Clear marks.
    let heap = &mut rt.heap;
    heap.wide_cache = None;
    heap.objects.marks.iter_mut().for_each(|b| *b = false);
    heap.strings.marks.iter_mut().for_each(|b| *b = false);
    heap.symbols.marks.iter_mut().for_each(|b| *b = false);
    heap.envs.marks.iter_mut().for_each(|b| *b = false);
    heap.codes.marks.iter_mut().for_each(|b| *b = false);
    heap.bigints.marks.iter_mut().for_each(|b| *b = false);
    // Mark, then mark WeakMap values whose keys are reachable until nothing changes
    // (ephemerons).
    let mut weakmaps: Vec<u32> = Vec::new();
    loop {
        while let Some(c) = m.work.pop() {
            match c {
                Cell::Big(i) => {
                    if let Some(b) = heap.bigints.marks.get_mut(i as usize) {
                        *b = true;
                    }
                }
                Cell::Str(i) => {
                    let Some(b) = heap.strings.marks.get_mut(i as usize) else {
                        continue;
                    };
                    if *b {
                        continue;
                    }
                    *b = true;
                    // A rope holds its children (pushed, not recursed into).
                    if let Some(StrData::Rope(r)) = heap.strings.get(i).map(|s| &s.data) {
                        m.work.push(Cell::Str(r.left.0));
                        m.work.push(Cell::Str(r.right.0));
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
                    for (k, p) in o.props.entries() {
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
                            m.value(c.fields);
                            m.value(c.lexical);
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
                        ObjClass::BigInt(b) => m.work.push(Cell::Big(b.0)),
                        ObjClass::ArrayIter { target, .. } => m.value(*target),
                        ObjClass::StringIter { s, .. } => m.work.push(Cell::Str(s.0)),
                        ObjClass::ForIn { keys, obj, .. } => {
                            for &v in keys {
                                m.value(v);
                            }
                            m.value(*obj);
                        }
                        ObjClass::RegExp { source, flags, .. } => {
                            m.work.push(Cell::Str(source.0));
                            m.work.push(Cell::Str(flags.0));
                        }
                        ObjClass::RegExpStringIter { matcher, s, .. } => {
                            m.value(*matcher);
                            m.work.push(Cell::Str(s.0));
                        }
                        ObjClass::Generator(d) => {
                            if let Some(f) = &d.frame {
                                m.saved(f);
                            }
                            for r in &d.queue {
                                m.value(r.value);
                                m.work.push(Cell::Obj(r.promise.0));
                            }
                        }
                        ObjClass::AsyncFn { frame, promise } => {
                            if let Some(f) = frame {
                                m.saved(f);
                            }
                            m.work.push(Cell::Obj(promise.0));
                        }
                        ObjClass::Promise(d) => {
                            m.value(d.result);
                            for r in d.fulfill.iter().chain(d.reject.iter()) {
                                m.reaction(r);
                            }
                        }
                        ObjClass::Record(items) => {
                            for &v in items {
                                m.value(v);
                            }
                        }
                        ObjClass::AsyncFromSyncIter { iter, next } => {
                            m.value(*iter);
                            m.value(*next);
                        }
                        ObjClass::Map(d) | ObjClass::Set(d) => {
                            for (k, v) in d.entries.iter().flatten() {
                                m.value(*k);
                                m.value(*v);
                            }
                        }
                        ObjClass::WeakMap(_) => weakmaps.push(i),
                        ObjClass::WeakRef(t) => m.value(*t),
                        ObjClass::ImportCell { .. } | ObjClass::ModuleNamespace(_) => {}
                        ObjClass::FinalizationRegistry(d) => {
                            m.value(d.0);
                            for &v in &d.1 {
                                m.value(v);
                            }
                        }
                        ObjClass::Proxy {
                            target, handler, ..
                        } => {
                            for x in [target, handler].into_iter().flatten() {
                                m.work.push(Cell::Obj(x.0));
                            }
                        }
                        ObjClass::MapIter { map, .. } => {
                            if let Some(mp) = map {
                                m.work.push(Cell::Obj(mp.0));
                            }
                        }
                        ObjClass::Host(h) => h.slots.iter().for_each(|&v| m.value(v)),
                        ObjClass::TypedArray(t) => m.work.push(Cell::Obj(t.buffer.0)),
                        ObjClass::DataView(d) => m.work.push(Cell::Obj(d.buffer.0)),
                        ObjClass::Intl(i) => {
                            if let Some(b) = i.bound {
                                m.work.push(Cell::Obj(b.0));
                            }
                        }
                        ObjClass::Ordinary
                        | ObjClass::WeakSet(_)
                        | ObjClass::ArrayBuffer(_)
                        | ObjClass::Error
                        | ObjClass::Date(_)
                        | ObjClass::Boolean(_)
                        | ObjClass::Number(_)
                        | ObjClass::Arguments { env: None, .. } => {}
                        ObjClass::Arguments { env: Some(e), .. } => m.work.push(Cell::Env(e.0)),
                    }
                }
            }
        }
        let mut more = false;
        for &w in &weakmaps {
            if let Some(ObjClass::WeakMap(t)) = heap.objects.get(w).map(|o| &o.class) {
                for (&k, &v) in t.iter() {
                    if heap.objects.marks.get(k as usize).copied().unwrap_or(false)
                        && !is_marked(heap, v)
                    {
                        m.value(v);
                        more = true;
                    }
                }
            }
        }
        for v in rt.host.gc_step(&heap.objects.marks) {
            m.value(v);
            more = true;
        }
        if !more {
            break;
        }
    }
    // Weak references: drop entries for unreachable keys and dead iterators.
    let omarks = heap.objects.marks.clone();
    let live = |k: u32| omarks.get(k as usize).copied().unwrap_or(false);
    rt.host.gc_finish(&omarks);
    for i in 0..heap.objects.slots.len() as u32 {
        if !live(i) {
            continue;
        }
        match heap.objects.get_mut(i).map(|o| &mut o.class) {
            Some(ObjClass::WeakMap(t)) => t.retain(|&k, _| live(k)),
            Some(ObjClass::WeakSet(t)) => t.retain(|&k| live(k)),
            Some(ObjClass::Map(d) | ObjClass::Set(d)) => d.iters.retain(|it| live(it.0)),
            _ => {}
        }
    }
    // Sweep.
    let mut bytes = 0usize;
    for i in 0..heap.objects.slots.len() {
        let marked = heap.objects.marks.get(i).copied().unwrap_or(false);
        if marked {
            if let Some(o) = heap.objects.get(i as u32) {
                bytes += super::heap::OBJECT_BYTES + o.props.capacity() * super::heap::PROP_BYTES;
                bytes += match &o.class {
                    ObjClass::Array { dense, .. } => dense.capacity() * 8,
                    ObjClass::Map(d) | ObjClass::Set(d) => d.approx_bytes(),
                    ObjClass::WeakMap(t) => t.capacity() * 24,
                    ObjClass::WeakSet(t) => t.capacity() * 8,
                    ObjClass::ArrayBuffer(b) => b.data.as_ref().map_or(0, Vec::capacity),
                    _ => 0,
                };
            }
        } else {
            heap.objects.release(i as u32);
        }
    }
    for i in 0..heap.strings.slots.len() {
        let marked = heap.strings.marks.get(i).copied().unwrap_or(false);
        if marked {
            if let Some(s) = heap.strings.get(i as u32) {
                bytes += STR_CELL_BYTES + s.data.unit_bytes();
            }
        } else if let Some(s) = heap.strings.release(i as u32) {
            if s.interned {
                if let Some(v) = s.data.flat_view() {
                    let h = heap.hash_view(&v);
                    heap.remove_interned(h, StrRef(i as u32));
                }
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
    // Trees and analyses lazy stubs keep alive count once per script.
    let mut lazy_scripts = std::collections::HashSet::new();
    for i in 0..heap.codes.slots.len() {
        if heap.codes.marks.get(i).copied().unwrap_or(false) {
            if let Some(c) = heap.codes.get(i as u32) {
                bytes += c.approx_bytes();
                if let Some(l) = &c.lazy {
                    if lazy_scripts.insert(std::rc::Rc::as_ptr(&l.script)) {
                        bytes += l.script.bytes;
                    }
                }
            }
        } else {
            heap.codes.release(i as u32);
        }
    }
    for i in 0..heap.bigints.slots.len() {
        if heap.bigints.marks.get(i).copied().unwrap_or(false) {
            if let Some(b) = heap.bigints.get(i as u32) {
                bytes += b.approx_bytes() + 48;
            }
        } else if let Some(b) = heap.bigints.release(i as u32) {
            heap.big_interned.remove(&*b);
        }
    }
    // Shapes: rebuild the transition tree from the live objects once it has grown well past
    // what they use (dead objects' transitions, keys that died). Shape ids change, so every
    // inline cache is cleared.
    if heap.shapes.len() > heap.shapes.compact_at {
        let mut fresh = super::heap::Shapes::default();
        for o in heap.objects.slots.iter_mut().flatten() {
            o.props.reshape(&mut fresh);
        }
        fresh.compact_at = super::heap::SHAPE_COMPACT_MIN.max(fresh.len().saturating_mul(2));
        heap.shapes = fresh;
        for c in heap.codes.slots.iter_mut().flatten() {
            c.clear_inline_caches();
        }
    }
    bytes += heap.shapes.approx_bytes();
    heap.bytes = bytes
        + heap.interned.capacity() * 16
        + heap.interned_more.capacity() * 32
        + heap
            .interned_more
            .values()
            .map(|v| v.capacity() * 4)
            .sum::<usize>();
    heap.since_gc = 0;
    rt.gc_threshold = MIN_GC_THRESHOLD.max(heap.bytes);
    rt.collections += 1;
}
