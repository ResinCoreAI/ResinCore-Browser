//! Host integration.
//!
//! - The test262 host (INTERPRETING.md): `$262` with `global`, `evalScript` and `gc`, and
//!   `print`. Used by the conformance runner and the fuzz targets; a browser realm does not
//!   install it.
//! - The embedder API that `resincore-webapi` builds on (phase-4 design §7.4, §12.1): host
//!   objects with a tag, an id and traced slots; host functions; persistent roots; and the
//!   weak `HostId` → wrapper table whose entries the collector keeps by [`HostGroup`].

use std::any::Any;
use std::collections::{HashMap, HashSet};

use super::heap::{
    CONFIGURABLE, ENUMERABLE, Handler, ObjClass, Prop, PropKey, Reaction, Slot, WC, WEC, WRITABLE,
};
use super::interp::CallInfo;
use super::module::ModuleSource;
use super::ops::ErrorType;
use super::runtime::{Abrupt, EvalError, Job, JsResult, Runtime};
use super::value::{ObjRef, Value};

impl Runtime {
    /// Define `$262` and `print` on the global object. `print` output is collected and read
    /// with [`Runtime::take_printed`].
    pub fn install_test262_host(&mut self) {
        let g = self.intr.global;
        let op = self.intr.object_proto;
        let host = self.alloc_obj(Some(op), ObjClass::Ordinary);
        self.put_str(host, "global", Value::object(g), WC);
        self.define_method(host, "evalScript", 1, eval_script_native);
        self.define_method(host, "gc", 0, gc_native);
        self.define_method(host, "detachArrayBuffer", 1, detach_native);
        self.put_str(g, "$262", Value::object(host), WC);
        self.define_method(g, "print", 1, print_native);
        self.scope_roots.clear();
    }

    /// Lines written by `print` since the last call.
    pub fn take_printed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.printed)
    }

    /// `v.constructor.name`, read through data properties only (no user code runs): how a
    /// conformance runner names the type of a thrown value.
    pub fn constructor_name(&self, v: Value) -> Option<String> {
        let o = v.as_object()?;
        let c = self.get_raw_data(o, PropKey::Str(self.names.constructor))?;
        let n = self.get_raw_data(c.as_object()?, PropKey::Str(self.names.name))?;
        Some(self.rust_string(n.as_string()?))
    }
}

fn eval_script_native(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let src = rt.to_string(v)?;
    let text = rt.rust_string(src);
    match rt.compile_script(&text) {
        Ok(code) => rt.run_script_code(code),
        Err(e) => Err(rt.throw(ErrorType::Syntax, &e.message)),
    }
}

fn detach_native(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.detach_buffer(v)?;
    Ok(Value::NULL)
}

fn gc_native(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    rt.collect_garbage();
    Ok(Value::UNDEFINED)
}

fn print_native(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_string(v)?;
    let line = rt.rust_string(s);
    if rt.printed.len() < 10_000 {
        rt.printed.push(line);
    }
    Ok(Value::UNDEFINED)
}

// ---------------------------------------------------------------------------------------
// Embedder API (phase-4 design §7.4, §12.1): host objects, host functions, persistent roots
// and the weak wrapper table that `resincore-webapi` builds its bindings on.
// ---------------------------------------------------------------------------------------

/// What a host object stands for on the embedder's side (for the browser: an encoded DOM
/// `NodeId`). Chosen by the embedder; the engine only compares them.
pub type HostId = u64;

/// How the collector treats the wrapper of a [`HostId`] (phase-4 design §7.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostGroup {
    /// Kept only while JavaScript can reach it (the host thing is gone or needs no help).
    Free,
    /// Kept even when nothing in JavaScript refers to it (a node in the document).
    Retained,
    /// Lives and dies with every other wrapper of the same group: if any wrapper of the group
    /// is reachable, all of them are kept (a detached subtree, keyed by its root).
    Tree(u64),
}

/// State the embedder keeps inside a [`Runtime`] (for the browser: the document and the
/// host hooks). Host functions reach it through [`Runtime::host_state_mut`].
///
/// The embedder must not hold a [`Value`] across a collection anywhere but in host-object
/// slots ([`Runtime::set_host_slot`]) or persistent roots ([`Runtime::add_root`]): the
/// collector does not see other copies, and their objects may be freed and reused.
pub trait HostState: Any + Send {
    /// The group of the wrapper registered for `id` (called during collection; must not
    /// change while the collector runs).
    fn group(&self, id: HostId) -> HostGroup;

    /// The wrappers of `ids` were collected; drop anything kept for them.
    fn collected(&mut self, _ids: &[HostId]) {}

    /// `self` as [`Any`] (for [`Runtime::host_state`]).
    fn as_any(&self) -> &dyn Any;

    /// `self` as mutable [`Any`] (for [`Runtime::host_state_mut`]).
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Resolve the module specifier `specifier` imported by module `referrer` (`None`
    /// for a classic script) to a module key. `Err` carries a message for a `TypeError`.
    fn resolve_module(
        &mut self,
        specifier: &str,
        referrer: Option<&str>,
    ) -> Result<String, String> {
        let _ = (specifier, referrer);
        Err("module loading is not supported".to_string())
    }

    /// Start loading the module `key`: return its source at once, or
    /// [`ModuleSource::Pending`] and deliver it later with [`Runtime::provide_module`].
    /// Must not call back into the runtime.
    fn load_module(&mut self, key: &str) -> ModuleSource {
        let _ = key;
        ModuleSource::Failed("module loading is not supported".to_string())
    }

    /// HTML/CSP "EnsureCSPDoesNotBlockStringCompilation": `false` refuses `eval` of a string
    /// and the `Function` constructors with an `EvalError` (a page whose policy lacks
    /// `'unsafe-eval'`). The default allows.
    fn can_compile_strings(&mut self) -> bool {
        true
    }

    /// Properties (name, string value) of `import.meta` for module `key`.
    fn import_meta(&mut self, key: &str) -> Vec<(String, String)> {
        let _ = key;
        Vec::new()
    }
}

/// An exception or termination raised inside the engine, as seen by host functions.
/// Return it from a host function to propagate it.
#[derive(Clone, Copy, Debug)]
pub struct Exception(pub(crate) Abrupt);

impl Exception {
    /// The thrown value; `None` for a termination (interrupt, step or heap limit), which
    /// host code must propagate and never swallow.
    pub fn thrown(&self) -> Option<Value> {
        match self.0 {
            Abrupt::Throw(v) => Some(v),
            Abrupt::Terminate(_) => None,
        }
    }
}

/// A builtin written by the embedder.
pub type HostFn = fn(&mut Runtime, &HostCall) -> Result<Value, Exception>;

/// The arguments of a host-function call. The values stay rooted for the whole call.
#[derive(Debug)]
pub struct HostCall {
    /// The `this` value.
    pub this: Value,
    /// The arguments.
    pub args: Vec<Value>,
    /// `new.target` (`undefined` for a call).
    pub new_target: Value,
    /// The function object being called.
    pub callee: ObjRef,
    /// The `data` given to [`Runtime::create_host_function`].
    pub data: u32,
}

impl HostCall {
    /// Argument `i`, or `undefined`.
    pub fn arg(&self, i: usize) -> Value {
        self.args.get(i).copied().unwrap_or(Value::UNDEFINED)
    }
}

/// A persistent root ([`Runtime::add_root`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RootId(u32);

/// Property attribute: writable.
pub const ATTR_WRITABLE: u8 = WRITABLE;
/// Property attribute: enumerable.
pub const ATTR_ENUMERABLE: u8 = ENUMERABLE;
/// Property attribute: configurable.
pub const ATTR_CONFIGURABLE: u8 = CONFIGURABLE;

/// Most host functions per runtime (they are created once per realm, not per call).
const MAX_HOST_FNS: usize = 1 << 16;
/// Most persistent roots per runtime.
const MAX_ROOTS: usize = 1 << 20;
/// Most slots of one host object.
const MAX_HOST_SLOTS: usize = 64;

/// The internal state of a host object (`ObjClass::Host`).
pub(crate) struct HostData {
    pub(crate) tag: u32,
    pub(crate) id: HostId,
    pub(crate) slots: Vec<Value>,
}

/// The embedder's part of a runtime.
#[derive(Default)]
pub(crate) struct HostSlot {
    pub(crate) state: Option<Box<dyn HostState>>,
    fns: Vec<(HostFn, u32)>,
    /// `HostId` → wrapper: weak (pruned after marking).
    wrappers: HashMap<HostId, ObjRef>,
    roots: Vec<Option<Value>>,
    free_roots: Vec<u32>,
    // Per-collection scratch.
    in_gc: bool,
    groups: HashMap<HostId, HostGroup>,
    live_groups: HashSet<u64>,
}

impl HostSlot {
    /// One step of the collector's fixpoint: values to mark now (persistent roots on the
    /// first step, then wrappers kept by their group). Empty when nothing changes.
    pub(crate) fn gc_step(&mut self, marks: &[bool]) -> Vec<Value> {
        let marked = |o: ObjRef| marks.get(o.0 as usize).copied().unwrap_or(false);
        let mut out = Vec::new();
        if !self.in_gc {
            self.in_gc = true;
            out.extend(self.roots.iter().flatten().copied());
            let state = self.state.as_deref();
            self.groups = self
                .wrappers
                .keys()
                .map(|&id| (id, state.map_or(HostGroup::Free, |s| s.group(id))))
                .collect();
        }
        for (id, &o) in &self.wrappers {
            if let (true, Some(HostGroup::Tree(g))) = (marked(o), self.groups.get(id)) {
                self.live_groups.insert(*g);
            }
        }
        for (id, &o) in &self.wrappers {
            let keep = match self.groups.get(id) {
                Some(HostGroup::Retained) => true,
                Some(HostGroup::Tree(g)) => self.live_groups.contains(g),
                _ => false,
            };
            if keep && !marked(o) {
                out.push(Value::object(o));
            }
        }
        out
    }

    /// After marking: drop the wrappers that die and tell the host.
    pub(crate) fn gc_finish(&mut self, marks: &[bool]) {
        let marked = |o: ObjRef| marks.get(o.0 as usize).copied().unwrap_or(false);
        let mut dead = Vec::new();
        self.wrappers.retain(|&id, &mut o| {
            let live = marked(o);
            if !live {
                dead.push(id);
            }
            live
        });
        self.in_gc = false;
        self.groups = HashMap::new();
        self.live_groups.clear();
        if !dead.is_empty() {
            if let Some(s) = self.state.as_deref_mut() {
                s.collected(&dead);
            }
        }
    }
}

fn host_trampoline(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let index = match rt.heap.obj(ci.callee).map(|o| &o.class) {
        Some(ObjClass::Native(n)) => n.data.as_number().unwrap_or(-1.0),
        _ => -1.0,
    };
    let Some(&(f, data)) = (index >= 0.0)
        .then(|| rt.host.fns.get(index as usize))
        .flatten()
    else {
        return Err(rt.type_error("invalid host function"));
    };
    let call = HostCall {
        this: ci.this,
        args: rt.args_vec(ci),
        new_target: ci.new_target,
        callee: ci.callee,
        data,
    };
    f(rt, &call).map_err(|e| e.0)
}

impl Runtime {
    // ---- host state ----

    /// Install the embedder's state (replacing any previous one).
    pub fn set_host_state(&mut self, state: Box<dyn HostState>) {
        self.host.state = Some(state);
    }

    /// The embedder's state, if it is a `T`.
    pub fn host_state<T: HostState>(&self) -> Option<&T> {
        self.host.state.as_deref()?.as_any().downcast_ref()
    }

    /// The embedder's state, mutably, if it is a `T`.
    pub fn host_state_mut<T: HostState>(&mut self) -> Option<&mut T> {
        self.host.state.as_deref_mut()?.as_any_mut().downcast_mut()
    }

    // ---- realm objects ----

    /// The global object.
    pub fn global_object(&self) -> ObjRef {
        self.intr.global
    }

    /// `%Object.prototype%`.
    pub fn object_prototype(&self) -> ObjRef {
        self.intr.object_proto
    }

    /// `%Function.prototype%`.
    pub fn function_prototype(&self) -> ObjRef {
        self.intr.function_proto
    }

    /// A new ordinary object with prototype `proto`.
    pub fn create_object(&mut self, proto: Option<ObjRef>) -> ObjRef {
        self.alloc_obj(proto, ObjClass::Ordinary)
    }

    /// Set `o.[[Prototype]]` directly (setup of host objects; no proxy traps run).
    pub fn set_prototype(&mut self, o: ObjRef, proto: Option<ObjRef>) {
        if let Some(obj) = self.heap.obj_mut(o) {
            obj.proto = proto;
        }
    }

    /// A function object that runs `f`. `data` is passed back in [`HostCall::data`];
    /// `constructor` makes it callable with `new`. Throws a `RangeError` after 65,536 host
    /// functions (they belong to the realm's setup, not to per-call work).
    pub fn create_host_function(
        &mut self,
        name: &str,
        length: u32,
        f: HostFn,
        data: u32,
        constructor: bool,
    ) -> Result<ObjRef, Exception> {
        if self.host.fns.len() >= MAX_HOST_FNS {
            return Err(Exception(self.range_error("too many host functions")));
        }
        let index = self.host.fns.len();
        self.host.fns.push((f, data));
        let o = self.native_fn(name, length, host_trampoline, constructor);
        if let Some(ObjClass::Native(n)) = self.heap.obj_mut(o).map(|x| &mut x.class) {
            n.data = Value::number(index as f64);
        }
        Ok(o)
    }

    // ---- properties ----

    /// Define (or replace) the data property `name` with attribute bits `ATTR_*`.
    pub fn define_value(&mut self, o: ObjRef, name: &str, v: Value, attrs: u8) {
        self.put_str(o, name, v, attrs & WEC);
    }

    /// Define (or replace) the accessor property `name`; `attrs` takes `ATTR_ENUMERABLE`
    /// and `ATTR_CONFIGURABLE`.
    pub fn define_accessor_property(
        &mut self,
        o: ObjRef,
        name: &str,
        get: Option<ObjRef>,
        set: Option<ObjRef>,
        attrs: u8,
    ) {
        let key = self.key(name);
        let slot = Slot::Accessor(
            get.map_or(Value::UNDEFINED, Value::object),
            set.map_or(Value::UNDEFINED, Value::object),
        );
        if let Some(obj) = self.heap.obj_mut(o) {
            obj.props.set(
                key,
                Prop {
                    slot,
                    flags: attrs & (ENUMERABLE | CONFIGURABLE),
                },
            );
        }
    }

    /// `Get(o, name)` (may run getters).
    pub fn get_property(&mut self, o: ObjRef, name: &str) -> Result<Value, Exception> {
        let key = self.key(name);
        self.get(o, key).map_err(Exception)
    }

    /// `Set(o, name, v, true)` (may run setters).
    pub fn set_property(&mut self, o: ObjRef, name: &str, v: Value) -> Result<(), Exception> {
        let key = self.key(name);
        self.set(o, key, v, true).map_err(Exception)
    }

    // ---- calls and conversions ----

    /// Whether `v` is callable.
    pub fn is_callable_value(&self, v: Value) -> bool {
        self.is_callable(v)
    }

    /// `Call(f, this, args)`.
    pub fn call_function(
        &mut self,
        f: Value,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Exception> {
        self.call(f, this, args).map_err(Exception)
    }

    /// Queue a microtask that calls `f` (`queueMicrotask`): it runs at the next
    /// [`Runtime::run_jobs`] or after the running script. An exception it throws is dropped
    /// like an unhandled promise job's.
    pub fn enqueue_microtask(&mut self, f: Value) {
        self.jobs.push_back(Job::Reaction {
            reaction: Reaction {
                cap: None,
                handler: Handler::Js(f),
            },
            arg: Value::UNDEFINED,
            rejected: false,
        });
    }

    /// A new string value.
    pub fn create_string(&mut self, s: &str) -> Value {
        self.new_str(s)
    }

    /// The contents of a string value (`None` for other values; nothing runs).
    pub fn string_contents(&self, v: Value) -> Option<String> {
        v.as_string().map(|s| self.rust_string(s))
    }

    /// `ToString(v)` (may run user code).
    pub fn convert_to_string(&mut self, v: Value) -> Result<String, Exception> {
        let s = self.to_string(v).map_err(Exception)?;
        Ok(self.rust_string(s))
    }

    /// `ToNumber(v)` (may run user code).
    pub fn convert_to_number(&mut self, v: Value) -> Result<f64, Exception> {
        self.to_number(v).map_err(Exception)
    }

    /// `ToBoolean(v)`.
    pub fn convert_to_boolean(&self, v: Value) -> bool {
        self.to_boolean(v)
    }

    /// A new `TypeError` to throw.
    pub fn throw_type_error(&mut self, msg: &str) -> Exception {
        Exception(self.type_error(msg))
    }

    /// A new Array holding `items`.
    pub fn create_array(&mut self, items: Vec<Value>) -> ObjRef {
        self.new_array(items)
    }

    /// Run `src` as a classic script in the global scope from inside a host function (HTML:
    /// a script element that script inserts runs at once). There is no microtask checkpoint:
    /// the task around it performs one. A syntax error is thrown as a `SyntaxError`.
    pub fn run_nested_script(&mut self, src: &str) -> Result<Value, Exception> {
        match self.compile_script(src) {
            Ok(code) => self.run_script_code(code).map_err(Exception),
            Err(e) => Err(Exception(self.throw(ErrorType::Syntax, &e.message))),
        }
    }

    /// A new `RangeError` to throw.
    pub fn throw_range_error(&mut self, msg: &str) -> Exception {
        Exception(self.range_error(msg))
    }

    /// Throw `v`.
    pub fn throw_value(&mut self, v: Value) -> Exception {
        Exception(Abrupt::Throw(v))
    }

    /// An exception as the [`EvalError`] that [`Runtime::eval_script`] would report.
    pub fn describe(&mut self, e: Exception) -> EvalError {
        match e.0 {
            Abrupt::Throw(value) => {
                let message = self.describe_exception(value);
                EvalError::Thrown { value, message }
            }
            Abrupt::Terminate(t) => EvalError::Terminated(t),
        }
    }

    /// Drop the temporary roots of values created outside a script (embedder setup code).
    /// Values not reachable from the global object, a persistent root or a host slot may be
    /// collected afterwards. Does nothing while a script runs.
    pub fn release_temporaries(&mut self) {
        if self.frames.is_empty() && self.native_depth == 0 {
            self.scope_roots.clear();
        }
    }

    // ---- host objects and the wrapper table ----

    /// A new host object (`tag` names its interface, `id` the host thing) with prototype
    /// `proto`. It is not entered in the wrapper table.
    pub fn create_host_object(&mut self, proto: Option<ObjRef>, tag: u32, id: HostId) -> ObjRef {
        self.alloc_obj(
            proto,
            ObjClass::Host(Box::new(HostData {
                tag,
                id,
                slots: Vec::new(),
            })),
        )
    }

    /// The wrapper of `id` if one is alive.
    pub fn wrapper(&self, id: HostId) -> Option<ObjRef> {
        self.host.wrappers.get(&id).copied()
    }

    /// The wrapper of `id`: the existing one, or a new host object entered in the weak
    /// wrapper table (so `document.body === document.body`).
    pub fn create_wrapper(&mut self, proto: Option<ObjRef>, tag: u32, id: HostId) -> ObjRef {
        if let Some(o) = self.wrapper(id) {
            self.scope_roots.push(Value::object(o));
            return o;
        }
        let o = self.create_host_object(proto, tag, id);
        self.host.wrappers.insert(id, o);
        o
    }

    /// Number of live entries in the wrapper table.
    pub fn wrapper_count(&self) -> usize {
        self.host.wrappers.len()
    }

    /// `(tag, id)` of a host object.
    pub fn host_info(&self, v: Value) -> Option<(u32, HostId)> {
        match &self.heap.obj(v.as_object()?)?.class {
            ObjClass::Host(h) => Some((h.tag, h.id)),
            _ => None,
        }
    }

    /// Slot `i` of a host object (`undefined` if unset or not a host object).
    pub fn host_slot(&self, o: ObjRef, i: usize) -> Value {
        match self.heap.obj(o).map(|x| &x.class) {
            Some(ObjClass::Host(h)) => h.slots.get(i).copied().unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        }
    }

    /// Set slot `i` (< 64) of a host object; the collector traces slots. Returns `false` if
    /// `o` is not a host object or `i` is out of range.
    pub fn set_host_slot(&mut self, o: ObjRef, i: usize, v: Value) -> bool {
        if i >= MAX_HOST_SLOTS {
            return false;
        }
        match self.heap.obj_mut(o).map(|x| &mut x.class) {
            Some(ObjClass::Host(h)) => {
                if h.slots.len() <= i {
                    h.slots.resize(i + 1, Value::UNDEFINED);
                }
                h.slots[i] = v;
                true
            }
            _ => false,
        }
    }

    // ---- persistent roots ----

    /// Keep `v` alive until [`Runtime::remove_root`] (timer callbacks and the like). `None`
    /// after 2^20 live roots.
    pub fn add_root(&mut self, v: Value) -> Option<RootId> {
        if let Some(i) = self.host.free_roots.pop() {
            if let Some(slot) = self.host.roots.get_mut(i as usize) {
                *slot = Some(v);
                return Some(RootId(i));
            }
        }
        if self.host.roots.len() >= MAX_ROOTS {
            return None;
        }
        self.host.roots.push(Some(v));
        Some(RootId(self.host.roots.len() as u32 - 1))
    }

    /// The value of a persistent root (`undefined` once removed).
    pub fn root_value(&self, r: RootId) -> Value {
        self.host
            .roots
            .get(r.0 as usize)
            .copied()
            .flatten()
            .unwrap_or(Value::UNDEFINED)
    }

    /// Release a persistent root.
    pub fn remove_root(&mut self, r: RootId) {
        if let Some(slot @ Some(_)) = self.host.roots.get_mut(r.0 as usize) {
            *slot = None;
            self.host.free_roots.push(r.0);
        }
    }
}
