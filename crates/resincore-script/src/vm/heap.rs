//! The heap: one arena per kind of cell, addressed by 32-bit index (phase-4 design §6.2).
//!
//! Nothing here allocates on the JavaScript side's behalf without counting the bytes in
//! [`Heap::bytes`]; the garbage collector (`gc.rs`) frees slots and recomputes the count.

use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use std::collections::VecDeque;

use super::bignum::BigInt;
use super::bytecode::{Code, CodeKind, Flavor, Reg};
use super::interp::NativeFn;
use super::jsstr::{ROPE_CHUNK, ROPE_MAX_DEPTH, ROPE_MIN, Rope, STR_CELL_BYTES, StrData, StrView};
use super::value::{BigRef, CodeRef, EnvRef, ObjRef, StrRef, SymRef, Value};

/// A slot arena with a free list and a mark bit per slot.
pub(crate) struct Arena<T> {
    pub(crate) slots: Vec<Option<T>>,
    pub(crate) marks: Vec<bool>,
    free: Vec<u32>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Arena {
            slots: Vec::new(),
            marks: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> Arena<T> {
    pub(crate) fn alloc(&mut self, value: T) -> u32 {
        if let Some(i) = self.free.pop() {
            if let Some(slot) = self.slots.get_mut(i as usize) {
                *slot = Some(value);
                return i;
            }
        }
        self.slots.push(Some(value));
        self.marks.push(false);
        (self.slots.len() - 1) as u32
    }

    #[inline]
    pub(crate) fn get(&self, i: u32) -> Option<&T> {
        self.slots.get(i as usize).and_then(Option::as_ref)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, i: u32) -> Option<&mut T> {
        self.slots.get_mut(i as usize).and_then(Option::as_mut)
    }

    pub(crate) fn release(&mut self, i: u32) -> Option<T> {
        let v = self.slots.get_mut(i as usize).and_then(Option::take);
        if v.is_some() {
            self.free.push(i);
        }
        v
    }
}

/// A JavaScript string (UTF-16 code units, stored as described in `jsstr.rs`).
pub(crate) struct JsStr {
    pub(crate) data: StrData,
    pub(crate) interned: bool,
}

/// A symbol.
pub(crate) struct Symbol {
    pub(crate) description: Value,
    /// A class private name: never an own key that reflection can see.
    pub(crate) private: bool,
}

/// A property key: an array index, an (interned) string, or a symbol.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum PropKey {
    Index(u32),
    Str(StrRef),
    Sym(SymRef),
}

pub(crate) const WRITABLE: u8 = 1;
pub(crate) const ENUMERABLE: u8 = 2;
pub(crate) const CONFIGURABLE: u8 = 4;
pub(crate) const WEC: u8 = WRITABLE | ENUMERABLE | CONFIGURABLE;
/// Builtin methods and most intrinsic data properties: writable, configurable, not enumerable.
pub(crate) const WC: u8 = WRITABLE | CONFIGURABLE;

/// A property's value part.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Slot {
    Data(Value),
    /// Getter and setter (`undefined` when absent).
    Accessor(Value, Value),
}

/// One own property.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Prop {
    pub(crate) slot: Slot,
    pub(crate) flags: u8,
}

impl Prop {
    pub(crate) fn data(v: Value, flags: u8) -> Prop {
        Prop {
            slot: Slot::Data(v),
            flags,
        }
    }

    pub(crate) fn enumerable(&self) -> bool {
        self.flags & ENUMERABLE != 0
    }

    pub(crate) fn configurable(&self) -> bool {
        self.flags & CONFIGURABLE != 0
    }

    pub(crate) fn is_writable_data(&self) -> bool {
        matches!(self.slot, Slot::Data(_)) && self.writable()
    }

    pub(crate) fn writable(&self) -> bool {
        self.flags & WRITABLE != 0
    }
}

const INDEX_THRESHOLD: usize = 8;

// ---- shapes (hidden classes, phase-4 design §8.2) ----
//
// A shape names the ordered key list of an object together with each key's attribute flags
// and data/accessor kind. Shapes form a transition tree per heap: adding a property moves an
// object to the child of its shape for (key, attributes), found or created. Two objects with
// the same shape id have the same keys in the same entry positions with the same attributes,
// so an inline cache can check a shape id and read an entry position without hashing.
//
// Shape nodes name keys by their `StrRef`/`SymRef` number. They do not keep the key cells
// alive: a node whose key died is only reachable from objects that are dead too (a live
// object keeps its own keys alive, and those keys are the very numbers its shape chain
// names). If the number is later reused for another string, a new object that adds that
// key reaches the same node, and the node then describes that object exactly: shapes only
// ever compare key numbers with key numbers held by live objects. An inline cache compares
// its site's key, a constant kept alive by the code that owns the cache, so the cached
// "key K is at slot i" / "key K is absent" facts stay true for every object of that shape.
// When the tree grows large, the collector rebuilds it from the live objects and clears all
// inline caches (`Shapes::compact_at`).

/// The empty shape (no properties).
pub(crate) const ROOT_SHAPE: u32 = 0;
/// Dictionary mode: the object's layout is not described by a shape; never hits a cache.
pub(crate) const DICT_SHAPE: u32 = u32::MAX;
/// Objects with more own properties than this go to dictionary mode.
const MAX_SHAPE_PROPS: usize = 64;
/// Upper bound on shape nodes; past it, objects that add properties go to dictionary mode.
pub(crate) const MAX_SHAPES: usize = 1 << 20;
/// The collector rebuilds the tree once it has more nodes than this (and twice what the last
/// rebuild left).
pub(crate) const SHAPE_COMPACT_MIN: usize = 1 << 16;
/// Attribute bit of an accessor property in a shape.
const ATTR_ACCESSOR: u8 = 8;

thread_local! {
    static LOOKUPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Number of keyed own-property lookups (`PropertyMap::find`) performed on this thread.
pub(crate) fn property_lookups() -> u64 {
    LOOKUPS.with(std::cell::Cell::get)
}

fn prop_attrs(p: &Prop) -> u8 {
    let kind = match p.slot {
        Slot::Data(_) => 0,
        Slot::Accessor(..) => ATTR_ACCESSOR,
    };
    (p.flags & WEC) | kind
}

struct ShapeNode {
    parent: u32,
    key: PropKey,
    /// Read by the debug consistency check only (the children map keys on it).
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    attrs: u8,
}

/// The shape transition tree.
pub(crate) struct Shapes {
    nodes: Vec<ShapeNode>,
    children: HashMap<(u32, PropKey, u8), u32>,
    /// Node count above which the collector rebuilds the tree.
    pub(crate) compact_at: usize,
}

impl Default for Shapes {
    fn default() -> Self {
        Shapes {
            nodes: vec![ShapeNode {
                parent: ROOT_SHAPE,
                key: PropKey::Index(0),
                attrs: 0,
            }],
            children: HashMap::new(),
            compact_at: SHAPE_COMPACT_MIN,
        }
    }
}

impl Shapes {
    /// The shape after adding `key` with `attrs` to `parent` (dictionary mode when the tree
    /// is full or `parent` is a dictionary).
    fn child(&mut self, parent: u32, key: PropKey, attrs: u8) -> u32 {
        if parent == DICT_SHAPE {
            return DICT_SHAPE;
        }
        if let Some(&c) = self.children.get(&(parent, key, attrs)) {
            return c;
        }
        if self.nodes.len() >= MAX_SHAPES {
            return DICT_SHAPE;
        }
        let id = self.nodes.len() as u32;
        self.nodes.push(ShapeNode { parent, key, attrs });
        self.children.insert((parent, key, attrs), id);
        id
    }

    fn parent(&self, s: u32) -> u32 {
        self.nodes.get(s as usize).map_or(DICT_SHAPE, |n| n.parent)
    }

    /// The shape reached from `parent` by adding `key` as a plain (writable, enumerable,
    /// configurable) data property, if it exists already.
    pub(crate) fn existing_child(&self, parent: u32, key: PropKey) -> Option<u32> {
        self.children.get(&(parent, key, WEC)).copied()
    }

    /// The key that node `s` adds (`None` for the root and unknown ids).
    pub(crate) fn node_key(&self, s: u32) -> Option<PropKey> {
        if s == ROOT_SHAPE {
            return None;
        }
        self.nodes.get(s as usize).map(|n| n.key)
    }

    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<ShapeNode>() + self.children.capacity() * 32
    }

    /// Whether node `s` names `key` (debug checks).
    #[cfg(debug_assertions)]
    fn node_matches(&self, s: u32, key: PropKey, attrs: u8) -> bool {
        self.nodes
            .get(s as usize)
            .is_some_and(|n| n.key == key && n.attrs == attrs)
    }
}

/// Own properties in insertion order, with a hash index once there are more than a few, and
/// the shape that describes them (or [`DICT_SHAPE`]).
///
/// Invariant: unless the shape is [`DICT_SHAPE`], entry `i` has the key and attributes of
/// the `i`-th node on the shape's path from the root. Every change of keys or attributes
/// goes through `set`/`remove`, which keep it.
#[derive(Default)]
pub(crate) struct PropertyMap {
    entries: Vec<(PropKey, Prop)>,
    index: Option<HashMap<PropKey, u32>>,
    shape: u32,
}

impl PropertyMap {
    #[inline]
    pub(crate) fn entries(&self) -> &[(PropKey, Prop)] {
        &self.entries
    }

    #[inline]
    pub(crate) fn shape(&self) -> u32 {
        self.shape
    }

    pub(crate) fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    pub(crate) fn find(&self, key: PropKey) -> Option<usize> {
        LOOKUPS.with(|c| c.set(c.get().wrapping_add(1)));
        match &self.index {
            Some(ix) => ix.get(&key).map(|&i| i as usize),
            None => self.entries.iter().position(|(k, _)| *k == key),
        }
    }

    pub(crate) fn get(&self, key: PropKey) -> Option<&Prop> {
        self.find(key)
            .and_then(|i| self.entries.get(i))
            .map(|(_, p)| p)
    }

    /// The value cell of an own data property and its flags (attributes cannot change
    /// through it, so the shape stays valid).
    pub(crate) fn data_mut(&mut self, key: PropKey) -> Option<(&mut Value, u8)> {
        let i = self.find(key)?;
        match self.entries.get_mut(i) {
            Some((
                _,
                Prop {
                    slot: Slot::Data(v),
                    flags,
                },
            )) => Some((v, *flags)),
            _ => None,
        }
    }

    /// The data value at entry `slot` (inline caches).
    #[inline]
    pub(crate) fn slot_value(&self, slot: u32) -> Option<Value> {
        match self.entries.get(slot as usize) {
            Some((
                _,
                Prop {
                    slot: Slot::Data(v),
                    ..
                },
            )) => Some(*v),
            _ => None,
        }
    }

    /// The data value cell at entry `slot` (inline caches).
    #[inline]
    pub(crate) fn slot_value_mut(&mut self, slot: u32) -> Option<&mut Value> {
        match self.entries.get_mut(slot as usize) {
            Some((
                _,
                Prop {
                    slot: Slot::Data(v),
                    ..
                },
            )) => Some(v),
            _ => None,
        }
    }

    fn push_entry(&mut self, key: PropKey, prop: Prop) {
        let i = self.entries.len() as u32;
        self.entries.push((key, prop));
        if let Some(ix) = &mut self.index {
            ix.insert(key, i);
        } else if self.entries.len() > INDEX_THRESHOLD {
            self.index = Some(
                self.entries
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _))| (*k, i as u32))
                    .collect(),
            );
        }
    }

    /// Insert or replace.
    pub(crate) fn set(&mut self, shapes: &mut Shapes, key: PropKey, prop: Prop) {
        if let Some(i) = self.find(key) {
            if let Some(e) = self.entries.get_mut(i) {
                if self.shape != DICT_SHAPE && prop_attrs(&e.1) != prop_attrs(&prop) {
                    // An attribute change: rather than branching the tree for it, the
                    // object leaves the shape system.
                    self.shape = DICT_SHAPE;
                }
                e.1 = prop;
            }
            return;
        }
        if self.shape != DICT_SHAPE {
            self.shape =
                if matches!(key, PropKey::Index(_)) || self.entries.len() >= MAX_SHAPE_PROPS {
                    DICT_SHAPE
                } else {
                    shapes.child(self.shape, key, prop_attrs(&prop))
                };
        }
        self.push_entry(key, prop);
    }

    /// Append a new property whose shape transition `self.shape → to` an inline cache has
    /// already resolved (the caller checked that `key` is absent and `to` is the child of
    /// the current shape for `key` and `prop`'s attributes).
    pub(crate) fn push_shaped(&mut self, key: PropKey, prop: Prop, to: u32) {
        self.shape = to;
        self.push_entry(key, prop);
    }

    pub(crate) fn remove(&mut self, shapes: &Shapes, key: PropKey) -> Option<Prop> {
        let i = self.find(key)?;
        if self.shape != DICT_SHAPE {
            // Removing the last property goes back to the parent shape; any other removal
            // goes to dictionary mode.
            self.shape = if i + 1 == self.entries.len() {
                shapes.parent(self.shape)
            } else {
                DICT_SHAPE
            };
        }
        let (_, p) = self.entries.remove(i);
        if let Some(ix) = &mut self.index {
            ix.remove(&key);
            for (j, (k, _)) in self.entries.iter().enumerate().skip(i) {
                ix.insert(*k, j as u32);
            }
        }
        Some(p)
    }

    /// Rebuild the shape in a fresh tree (collector compaction).
    pub(crate) fn reshape(&mut self, shapes: &mut Shapes) {
        if self.shape == DICT_SHAPE {
            return;
        }
        let mut s = ROOT_SHAPE;
        for (k, p) in &self.entries {
            s = shapes.child(s, *k, prop_attrs(p));
        }
        self.shape = s;
    }

    pub(crate) fn has_index_keys(&self) -> bool {
        // Index keys always send an object to dictionary mode.
        self.shape == DICT_SHAPE
            && self
                .entries
                .iter()
                .any(|(k, _)| matches!(k, PropKey::Index(_)))
    }

    /// Debug check of the shape invariant.
    #[cfg(debug_assertions)]
    pub(crate) fn shape_consistent(&self, shapes: &Shapes) -> bool {
        if self.shape == DICT_SHAPE {
            return true;
        }
        let mut s = self.shape;
        for (k, p) in self.entries.iter().rev() {
            if !shapes.node_matches(s, *k, prop_attrs(p)) {
                return false;
            }
            s = shapes.parent(s);
        }
        s == ROOT_SHAPE
    }
}

/// Iteration kind of an array iterator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IterKind {
    Keys,
    Values,
    Entries,
}

/// A closure: compiled code plus the environment it captured.
pub(crate) struct Closure {
    pub(crate) code: CodeRef,
    pub(crate) env: Option<EnvRef>,
    pub(crate) home: Option<ObjRef>,
    /// For class constructors: the instance element list (`Op::SetFields`), or undefined.
    pub(crate) fields: Value,
    /// For arrow functions: the function object whose `this`, `super()` and class fields
    /// the arrow uses (the nearest enclosing non-arrow function), or undefined.
    pub(crate) lexical: Value,
}

/// A builtin implemented in Rust.
#[derive(Clone, Copy)]
pub(crate) struct Native {
    pub(crate) f: NativeFn,
    pub(crate) ctor: bool,
    pub(crate) data: Value,
}

/// A suspended generator or async function activation: its registers and frame state.
pub(crate) struct SavedFrame {
    pub(crate) code: CodeRef,
    pub(crate) pc: u32,
    pub(crate) regs: Vec<Value>,
    /// Where the copied arguments start, relative to the first register.
    pub(crate) args_rel: u32,
    pub(crate) argc: u32,
    pub(crate) env: Option<EnvRef>,
    pub(crate) env_depth: u16,
    pub(crate) this: Value,
    pub(crate) new_target: Value,
    pub(crate) callee: Value,
    pub(crate) kind: CodeKind,
    pub(crate) flavor: Flavor,
    pub(crate) strict: bool,
    /// Register receiving the value sent on resumption (and, after a `yield`, the
    /// resumption kind in the next register).
    pub(crate) resume_reg: Reg,
    /// Suspended at `await` (a rejection is thrown at the suspension point).
    pub(crate) at_await: bool,
}

/// `[[GeneratorState]]` / `[[AsyncGeneratorState]]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GenState {
    Start,
    Yield,
    Executing,
    AwaitingReturn,
    Completed,
}

/// One queued `next`/`throw`/`return` of an async generator: the kind (`RESUME_*`), the
/// value, and the promise returned to the caller.
#[derive(Clone, Copy)]
pub(crate) struct AsyncGenRequest {
    pub(crate) kind: i32,
    pub(crate) value: Value,
    pub(crate) promise: ObjRef,
}

/// A generator or async generator object's state.
pub(crate) struct GenData {
    pub(crate) state: GenState,
    pub(crate) frame: Option<Box<SavedFrame>>,
    pub(crate) is_async: bool,
    pub(crate) queue: VecDeque<AsyncGenRequest>,
}

/// `[[PromiseState]]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

/// A `PromiseCapability` record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Capability {
    pub(crate) promise: Value,
    pub(crate) resolve: Value,
    pub(crate) reject: Value,
}

/// What a promise reaction runs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Handler {
    /// A JavaScript handler (`undefined`: pass the value or reason through).
    Js(Value),
    /// Resume the async function or async generator suspended at `await`.
    Await(ObjRef),
    /// An async generator's `return` while completed: the awaited value settles the request.
    AsyncGenReturn(ObjRef),
    /// `%AsyncFromSyncIteratorPrototype%`: wrap the value in an iterator result.
    Unwrap(bool),
}

/// A `PromiseReaction` record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reaction {
    pub(crate) cap: Option<Capability>,
    pub(crate) handler: Handler,
}

/// A promise's internal slots.
pub(crate) struct PromiseData {
    pub(crate) state: PromiseState,
    pub(crate) result: Value,
    pub(crate) fulfill: Vec<Reaction>,
    pub(crate) reject: Vec<Reaction>,
    pub(crate) handled: bool,
}

/// The entries of a `Map` or `Set` in insertion order. Deleted entries leave a hole so
/// that live iterators keep their place; holes are compacted away (and registered iterators
/// moved) once they outnumber the live entries.
#[derive(Default)]
pub(crate) struct MapData {
    pub(crate) entries: Vec<Option<(Value, Value)>>,
    /// Canonical key → entry index.
    pub(crate) index: HashMap<Value, u32>,
    /// Iterators over this map (weak: the collector drops dead ones).
    pub(crate) iters: Vec<ObjRef>,
}

impl MapData {
    pub(crate) fn live(&self) -> usize {
        self.index.len()
    }

    pub(crate) fn approx_bytes(&self) -> usize {
        self.entries.capacity() * 24 + self.index.capacity() * 16 + self.iters.capacity() * 4
    }
}

/// Internal state of the object kinds that have some.
pub(crate) enum ObjClass {
    Ordinary,
    Array {
        dense: Vec<Value>,
        length: u32,
        length_writable: bool,
    },
    Closure(Closure),
    Native(Native),
    Bound {
        target: ObjRef,
        this: Value,
        args: Box<[Value]>,
    },
    Error,
    Boolean(bool),
    Number(f64),
    String(StrRef),
    Symbol(SymRef),
    BigInt(BigRef),
    /// `env`/`map` are set for mapped (sloppy, simple-parameter) arguments objects:
    /// `map[i]` is the environment slot of parameter `i`, or `u32::MAX` once unmapped.
    Arguments {
        env: Option<EnvRef>,
        map: Vec<u32>,
    },
    ArrayIter {
        target: Value,
        index: u32,
        kind: IterKind,
        done: bool,
    },
    StringIter {
        s: StrRef,
        pos: u32,
        done: bool,
    },
    ForIn {
        keys: Vec<Value>,
        pos: usize,
        obj: Value,
    },
    RegExp {
        /// `[[OriginalSource]]`
        source: StrRef,
        /// `[[OriginalFlags]]`
        flags: StrRef,
        /// `[[RegExpMatcher]]`
        re: std::rc::Rc<crate::regexp::Regex>,
    },
    /// `[[DateValue]]`
    Date(f64),
    /// `%RegExpStringIteratorPrototype%` instances.
    RegExpStringIter {
        matcher: Value,
        s: StrRef,
        global: bool,
        unicode: bool,
        done: bool,
    },
    Generator(Box<GenData>),
    /// The state of a running async function (not visible to scripts).
    AsyncFn {
        frame: Option<Box<SavedFrame>>,
        promise: ObjRef,
    },
    Promise(Box<PromiseData>),
    /// Internal record of builtin closures (resolving functions, `Promise.all` elements).
    Record(Vec<Value>),
    AsyncFromSyncIter {
        iter: Value,
        next: Value,
    },
    /// A proxy exotic object; `target`/`handler` are `None` once revoked.
    Proxy {
        target: Option<ObjRef>,
        handler: Option<ObjRef>,
        callable: bool,
        ctor: bool,
    },
    Map(Box<MapData>),
    Set(Box<MapData>),
    /// Keys are object indices; an entry lives while its key does (ephemeron). Boxed to
    /// keep `ObjClass` small.
    #[allow(clippy::box_collection)]
    WeakMap(Box<HashMap<u32, Value>>),
    #[allow(clippy::box_collection)]
    WeakSet(Box<HashSet<u32>>),
    /// A `WeakRef`: its target (held strongly).
    WeakRef(Value),
    /// A `FinalizationRegistry`: the cleanup callback and the registered unregister tokens.
    #[allow(clippy::type_complexity)]
    FinalizationRegistry(Box<(Value, Vec<Value>)>),
    /// A `Map` or `Set` iterator (`map` is `None` once exhausted).
    MapIter {
        map: Option<ObjRef>,
        pos: u32,
        kind: IterKind,
    },
    /// An object of the embedder (a DOM wrapper, phase-4 design §7.4).
    Host(Box<super::host::HostData>),
    /// An `ArrayBuffer` (WP-B3).
    ArrayBuffer(Box<super::builtins::typed::BufferData>),
    /// A typed array (an integer-indexed exotic object).
    TypedArray(Box<super::builtins::typed::TypedData>),
    /// A `DataView`.
    DataView(Box<super::builtins::typed::ViewData>),
    /// An import binding: reads go to `slot` of module `module`'s environment.
    ImportCell {
        module: u32,
        slot: u16,
    },
    /// A module namespace exotic object.
    ModuleNamespace(u32),
    /// An `Intl.DateTimeFormat` or `Intl.NumberFormat`.
    Intl(Box<super::builtins::intl::IntlObj>),
}

/// An object.
pub(crate) struct Object {
    pub(crate) proto: Option<ObjRef>,
    pub(crate) class: ObjClass,
    pub(crate) props: PropertyMap,
    pub(crate) extensible: bool,
}

impl Object {
    pub(crate) fn new(proto: Option<ObjRef>, class: ObjClass) -> Object {
        Object {
            proto,
            class,
            props: PropertyMap::default(),
            extensible: true,
        }
    }

    pub(crate) fn is_callable(&self) -> bool {
        matches!(
            self.class,
            ObjClass::Closure(_)
                | ObjClass::Native(_)
                | ObjClass::Bound { .. }
                | ObjClass::Proxy { callable: true, .. }
        )
    }
}

/// Where the names of a dynamic environment's slots are kept.
#[derive(Clone, Copy)]
pub(crate) struct ScopeDescRef {
    pub(crate) code: CodeRef,
    pub(crate) index: u32,
}

/// An environment record.
pub(crate) enum Env {
    Decl {
        parent: Option<EnvRef>,
        slots: Vec<Value>,
        desc: Option<ScopeDescRef>,
        /// Bindings added by sloppy direct `eval` (name, value, mutable).
        extra: Vec<(StrRef, Value)>,
    },
    Object {
        parent: Option<EnvRef>,
        obj: ObjRef,
        with: bool,
    },
}

impl Env {
    pub(crate) fn parent(&self) -> Option<EnvRef> {
        match self {
            Env::Decl { parent, .. } | Env::Object { parent, .. } => *parent,
        }
    }
}

/// All cells.
#[derive(Default)]
pub(crate) struct Heap {
    pub(crate) objects: Arena<Object>,
    pub(crate) strings: Arena<JsStr>,
    pub(crate) symbols: Arena<Symbol>,
    pub(crate) envs: Arena<Env>,
    pub(crate) codes: Arena<Code>,
    pub(crate) bigints: Arena<Rc<BigInt>>,
    /// BigInts by value (weak, like `interned`): equal BigInts share one index, so `===`
    /// and `SameValueZero` compare BigInts by reference.
    pub(crate) big_interned: HashMap<Rc<BigInt>, BigRef>,
    /// Interned strings by the hash of their units (weak: the collector removes dead
    /// entries). The strings themselves are the keys' contents, so nothing is stored twice.
    pub(crate) interned: HashMap<u64, StrRef>,
    /// Further interned strings whose hash collides with an entry of `interned`.
    pub(crate) interned_more: HashMap<u64, Vec<StrRef>>,
    /// Keys of the string hash (random per heap).
    pub(crate) hash_state: RandomState,
    /// The UTF-16 copy of the last Latin-1 string a matcher asked for (cleared by each
    /// collection, before a slot can be reused).
    pub(crate) wide_cache: Option<(StrRef, Rc<[u16]>)>,
    /// Estimated bytes in use (recomputed by each collection).
    pub(crate) bytes: usize,
    /// Estimated bytes allocated since the last collection.
    pub(crate) since_gc: usize,
    /// The shape transition tree of all objects on this heap.
    pub(crate) shapes: Shapes,
}

pub(crate) const OBJECT_BYTES: usize = std::mem::size_of::<Object>() + 16;
pub(crate) const PROP_BYTES: usize = std::mem::size_of::<(PropKey, Prop)>();

impl Heap {
    #[inline]
    pub(crate) fn charge(&mut self, n: usize) {
        self.bytes = self.bytes.saturating_add(n);
        self.since_gc = self.since_gc.saturating_add(n);
    }

    pub(crate) fn alloc_object(&mut self, obj: Object) -> ObjRef {
        let extra = match &obj.class {
            ObjClass::Array { dense, .. } => dense.capacity() * 8,
            ObjClass::Bound { args, .. } => args.len() * 8,
            ObjClass::ForIn { keys, .. } => keys.capacity() * 8,
            _ => 0,
        };
        self.charge(OBJECT_BYTES + extra + obj.props.capacity() * PROP_BYTES);
        ObjRef(self.objects.alloc(obj))
    }

    pub(crate) fn alloc_string(&mut self, units: Box<[u16]>) -> StrRef {
        self.alloc_str_data(StrData::from_units(&units))
    }

    /// Allocate a string with this storage (which must be canonical when flat).
    pub(crate) fn alloc_str_data(&mut self, data: StrData) -> StrRef {
        self.charge(STR_CELL_BYTES + data.unit_bytes());
        StrRef(self.strings.alloc(JsStr {
            data,
            interned: false,
        }))
    }

    /// The hash of a string's units (the same for every representation).
    pub(crate) fn hash_view(&self, v: &StrView<'_>) -> u64 {
        v.hash_with(&self.hash_state)
    }

    /// The interned string equal to `v`, if any.
    fn lookup_interned(&self, v: &StrView<'_>, h: u64) -> Option<StrRef> {
        let same = |r: StrRef| {
            self.strings
                .get(r.0)
                .and_then(|s| s.data.flat_view())
                .is_some_and(|x| x == *v)
        };
        if let Some(&r) = self.interned.get(&h) {
            if same(r) {
                return Some(r);
            }
            if let Some(more) = self.interned_more.get(&h) {
                return more.iter().copied().find(|&r| same(r));
            }
        }
        None
    }

    fn insert_interned(&mut self, h: u64, r: StrRef) {
        if let Some(s) = self.strings.get_mut(r.0) {
            s.interned = true;
        }
        self.charge(16);
        match self.interned.entry(h) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(r);
            }
            std::collections::hash_map::Entry::Occupied(_) => {
                self.interned_more.entry(h).or_default().push(r);
            }
        }
    }

    /// Drop `r` (hash `h`) from the intern table (the collector, for a dead string).
    pub(crate) fn remove_interned(&mut self, h: u64, r: StrRef) {
        if self.interned.get(&h) == Some(&r) {
            let next = match self.interned_more.get_mut(&h) {
                Some(more) => {
                    let n = more.pop();
                    if more.is_empty() {
                        self.interned_more.remove(&h);
                    }
                    n
                }
                None => None,
            };
            match next {
                Some(n) => {
                    self.interned.insert(h, n);
                }
                None => {
                    self.interned.remove(&h);
                }
            }
        } else if let Some(more) = self.interned_more.get_mut(&h) {
            more.retain(|&x| x != r);
            if more.is_empty() {
                self.interned_more.remove(&h);
            }
        }
    }

    /// The canonical interned string with these units.
    pub(crate) fn intern(&mut self, units: &[u16]) -> StrRef {
        self.intern_view(StrView::from_units(units))
    }

    /// The canonical interned string with these units.
    pub(crate) fn intern_view(&mut self, v: StrView<'_>) -> StrRef {
        let h = self.hash_view(&v);
        if let Some(r) = self.lookup_interned(&v, h) {
            return r;
        }
        let r = self.alloc_str_data(StrData::from_view(v));
        self.insert_interned(h, r);
        r
    }

    /// The interned string equal to `s`, without interning it (`None`: there is none).
    pub(crate) fn find_interned(&self, s: StrRef) -> Option<StrRef> {
        let js = self.strings.get(s.0)?;
        if js.interned {
            return Some(s);
        }
        let v = self.view(s);
        let h = self.hash_view(&v);
        self.lookup_interned(&v, h)
    }

    /// Intern an existing string (returns the canonical ref).
    pub(crate) fn intern_ref(&mut self, s: StrRef) -> StrRef {
        self.flatten(s);
        let (h, found) = match self.strings.get(s.0) {
            Some(js) if js.interned => return s,
            Some(js) => match js.data.flat_view() {
                Some(v) => {
                    let h = self.hash_view(&v);
                    (h, self.lookup_interned(&v, h))
                }
                None => return s,
            },
            None => return self.intern(&[]),
        };
        if let Some(r) = found {
            return r;
        }
        self.insert_interned(h, s);
        s
    }

    pub(crate) fn intern_str(&mut self, s: &str) -> StrRef {
        if s.is_ascii() {
            return self.intern_view(StrView::Latin1(Cow::Borrowed(s.as_bytes())));
        }
        let units: Vec<u16> = s.encode_utf16().collect();
        self.intern(&units)
    }

    /// A string's code units as UTF-16 (copied unless stored as UTF-16).
    #[inline]
    pub(crate) fn str_units(&self, s: StrRef) -> Cow<'_, [u16]> {
        self.view(s).into_units()
    }

    /// A view of a string's units. Flat strings are borrowed; a rope that was not flattened
    /// yet is copied (callers that can should [`flatten`](Self::flatten) first).
    #[inline]
    pub(crate) fn view(&self, s: StrRef) -> StrView<'_> {
        match self.strings.get(s.0).map(|x| &x.data) {
            Some(StrData::Latin1(b)) => StrView::Latin1(Cow::Borrowed(b)),
            Some(StrData::Utf16(u)) => StrView::Utf16(Cow::Borrowed(u)),
            Some(StrData::Rope(r)) => self.rope_copy(r),
            None => StrView::Latin1(Cow::Borrowed(&[])),
        }
    }

    /// Number of code units.
    #[inline]
    pub(crate) fn str_len(&self, s: StrRef) -> usize {
        self.strings.get(s.0).map_or(0, |x| x.data.len())
    }

    /// The unit at `i` (descends a rope without flattening it).
    pub(crate) fn unit_at(&self, s: StrRef, i: usize) -> Option<u16> {
        let mut cur = s;
        let mut i = i;
        // Each step goes one level down; depth is bounded by `ROPE_MAX_DEPTH`.
        for _ in 0..=usize::from(ROPE_MAX_DEPTH) + 1 {
            match &self.strings.get(cur.0)?.data {
                StrData::Latin1(b) => return b.get(i).map(|&x| u16::from(x)),
                StrData::Utf16(u) => return u.get(i).copied(),
                StrData::Rope(r) => {
                    let ll = self.str_len(r.left);
                    if i < ll {
                        cur = r.left;
                    } else {
                        i -= ll;
                        cur = r.right;
                    }
                }
            }
        }
        None
    }

    /// Copy the leaves of rope `r`, left to right, into one view.
    fn rope_copy(&self, r: &Rope) -> StrView<'static> {
        let len = r.len as usize;
        if r.latin1 {
            let mut out: Vec<u8> = Vec::with_capacity(len);
            self.rope_leaves(r, len, |d| {
                if let StrData::Latin1(b) = d {
                    out.extend_from_slice(b);
                }
            });
            StrView::Latin1(Cow::Owned(out))
        } else {
            let mut out: Vec<u16> = Vec::with_capacity(len);
            self.rope_leaves(r, len, |d| match d {
                StrData::Latin1(b) => out.extend(b.iter().map(|&x| u16::from(x))),
                StrData::Utf16(u) => out.extend_from_slice(u),
                StrData::Rope(_) => {}
            });
            StrView::Utf16(Cow::Owned(out))
        }
    }

    /// Visit the flat leaves of `r` left to right (an explicit stack, no recursion). Stops
    /// after `len` units, so a malformed graph cannot loop.
    fn rope_leaves(&self, r: &Rope, len: usize, mut f: impl FnMut(&StrData)) {
        let mut stack: Vec<StrRef> = vec![r.right, r.left];
        let mut seen = 0usize;
        while let Some(x) = stack.pop() {
            let Some(js) = self.strings.get(x.0) else {
                continue;
            };
            match &js.data {
                StrData::Rope(n) => {
                    stack.push(n.right);
                    stack.push(n.left);
                }
                d => {
                    seen += d.len();
                    f(d);
                    if seen >= len {
                        return;
                    }
                }
            }
        }
    }

    /// Replace a rope's node with its flat units (no-op for a flat string). Later reads are
    /// O(1); the children become garbage unless something else holds them.
    pub(crate) fn flatten(&mut self, s: StrRef) {
        let Some(StrData::Rope(r)) = self.strings.get(s.0).map(|x| &x.data) else {
            return;
        };
        let r = *r;
        let data = match self.rope_copy(&r) {
            StrView::Latin1(b) => StrData::Latin1(b.into_owned().into_boxed_slice()),
            StrView::Utf16(u) => StrData::Utf16(u.into_owned().into()),
        };
        self.charge(data.unit_bytes());
        if let Some(js) = self.strings.get_mut(s.0) {
            js.data = data;
        }
    }

    /// The units of `s` as shared UTF-16 (for the regular-expression matcher, which works on
    /// `&[u16]`). Flattens a rope; widens Latin-1 into a one-entry cache.
    pub(crate) fn wide_units(&mut self, s: StrRef) -> Rc<[u16]> {
        self.flatten(s);
        if let Some((c, u)) = &self.wide_cache {
            if *c == s {
                return u.clone();
            }
        }
        let units: Rc<[u16]> = match self.strings.get(s.0).map(|x| &x.data) {
            Some(StrData::Utf16(u)) => return u.clone(),
            Some(StrData::Latin1(b)) => b.iter().map(|&x| u16::from(x)).collect(),
            _ => return Rc::from(&[][..]),
        };
        self.charge(units.len() * 2);
        self.wide_cache = Some((s, units.clone()));
        units
    }

    /// `a + b` for non-empty strings whose total length the caller checked: a copy when
    /// short, otherwise a rope node.
    pub(crate) fn concat(&mut self, a: StrRef, b: StrRef) -> StrRef {
        let (la, lb) = (self.str_len(a), self.str_len(b));
        let total = la + lb;
        if total < ROPE_MIN {
            return self.concat_flat(a, b);
        }
        let (Some(da), Some(db)) = (self.strings.get(a.0), self.strings.get(b.0)) else {
            return self.concat_flat(a, b);
        };
        let latin1 = da.data.is_latin1() && db.data.is_latin1();
        let b_flat = !matches!(db.data, StrData::Rope(_));
        // `rope + short`: re-make the rope with a longer right leaf instead of a deeper rope.
        if let (StrData::Rope(ra), true) = (&da.data, b_flat) {
            let ra = *ra;
            let right_flat = self
                .strings
                .get(ra.right.0)
                .is_some_and(|x| !matches!(x.data, StrData::Rope(_)));
            if right_flat && self.str_len(ra.right) + lb <= ROPE_CHUNK {
                let leaf = self.concat_flat(ra.right, b);
                return self.make_rope(ra.left, leaf, total, latin1);
            }
        }
        self.make_rope(a, b, total, latin1)
    }

    fn make_rope(&mut self, left: StrRef, right: StrRef, len: usize, latin1: bool) -> StrRef {
        let dl = self.strings.get(left.0).map_or(0, |x| x.data.depth());
        let dr = self.strings.get(right.0).map_or(0, |x| x.data.depth());
        let depth = dl.max(dr).saturating_add(1);
        let r = self.alloc_str_data(StrData::Rope(Rope {
            left,
            right,
            len: u32::try_from(len).unwrap_or(u32::MAX),
            depth,
            latin1,
        }));
        if depth > ROPE_MAX_DEPTH {
            self.flatten(r);
        }
        r
    }

    /// `a + b` copied into one flat string.
    fn concat_flat(&mut self, a: StrRef, b: StrRef) -> StrRef {
        let data = {
            let (va, vb) = (self.view(a), self.view(b));
            match (&va, &vb) {
                (StrView::Latin1(x), StrView::Latin1(y)) => {
                    let mut out = Vec::with_capacity(x.len() + y.len());
                    out.extend_from_slice(x);
                    out.extend_from_slice(y);
                    StrData::Latin1(out.into_boxed_slice())
                }
                _ => {
                    let mut out = Vec::with_capacity(va.len() + vb.len());
                    va.push_to(&mut out);
                    vb.push_to(&mut out);
                    StrData::from_vec(out)
                }
            }
        };
        self.alloc_str_data(data)
    }

    pub(crate) fn alloc_symbol(&mut self, description: Value) -> SymRef {
        self.charge(32);
        SymRef(self.symbols.alloc(Symbol {
            description,
            private: false,
        }))
    }

    /// A fresh private name (`#x`) of one class evaluation.
    pub(crate) fn alloc_private_name(&mut self, description: Value) -> SymRef {
        self.charge(32);
        SymRef(self.symbols.alloc(Symbol {
            description,
            private: true,
        }))
    }

    pub(crate) fn is_private(&self, s: SymRef) -> bool {
        self.symbols.get(s.0).is_some_and(|x| x.private)
    }

    /// A symbol's `[[Description]]` (a string or undefined).
    pub(crate) fn symbol_description(&self, s: SymRef) -> Value {
        self.symbols
            .get(s.0)
            .map_or(Value::UNDEFINED, |x| x.description)
    }

    /// The interned BigInt with this value.
    pub(crate) fn alloc_bigint(&mut self, b: BigInt) -> BigRef {
        if let Some(&r) = self.big_interned.get(&b) {
            return r;
        }
        self.charge(b.approx_bytes() + 48);
        let b = Rc::new(b);
        let r = BigRef(self.bigints.alloc(b.clone()));
        self.big_interned.insert(b, r);
        r
    }

    /// A BigInt's value (zero for a dangling reference).
    pub(crate) fn big(&self, r: BigRef) -> Rc<BigInt> {
        self.bigints.get(r.0).cloned().unwrap_or_default()
    }

    pub(crate) fn alloc_env(&mut self, env: Env) -> EnvRef {
        let n = match &env {
            Env::Decl { slots, .. } => slots.len() * 8,
            Env::Object { .. } => 0,
        };
        self.charge(48 + n);
        EnvRef(self.envs.alloc(env))
    }

    pub(crate) fn alloc_code(&mut self, code: Code) -> CodeRef {
        self.charge(code.approx_bytes());
        CodeRef(self.codes.alloc(code))
    }

    #[inline]
    pub(crate) fn obj(&self, r: ObjRef) -> Option<&Object> {
        self.objects.get(r.0)
    }

    #[inline]
    pub(crate) fn obj_mut(&mut self, r: ObjRef) -> Option<&mut Object> {
        self.objects.get_mut(r.0)
    }

    /// Insert or replace own property `key` of `o` (no checks; keeps the shape current).
    pub(crate) fn prop_set(&mut self, o: ObjRef, key: PropKey, prop: Prop) {
        let Heap {
            objects, shapes, ..
        } = self;
        if let Some(obj) = objects.get_mut(o.0) {
            obj.props.set(shapes, key, prop);
            #[cfg(debug_assertions)]
            debug_assert!(obj.props.shape_consistent(shapes));
        }
    }

    /// Remove own property `key` of `o` (no checks).
    pub(crate) fn prop_remove(&mut self, o: ObjRef, key: PropKey) -> Option<Prop> {
        let Heap {
            objects, shapes, ..
        } = self;
        let obj = objects.get_mut(o.0)?;
        let p = obj.props.remove(shapes, key);
        #[cfg(debug_assertions)]
        debug_assert!(obj.props.shape_consistent(shapes));
        p
    }

    #[inline]
    pub(crate) fn code(&self, r: CodeRef) -> Option<&Code> {
        self.codes.get(r.0)
    }

    #[inline]
    pub(crate) fn env(&self, r: EnvRef) -> Option<&Env> {
        self.envs.get(r.0)
    }

    #[inline]
    pub(crate) fn env_mut(&mut self, r: EnvRef) -> Option<&mut Env> {
        self.envs.get_mut(r.0)
    }
}
