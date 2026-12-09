//! [`Runtime`]: one heap, one realm, the register stack and the frames (phase-4 design §5).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use std::collections::VecDeque;

use super::heap::{CONFIGURABLE, Heap, Native, ObjClass, Object, Prop, PropKey, Reaction, WC};
use super::interp::{Frame, NativeFn};
use super::value::{Kind, ObjRef, StrRef, SymRef, Value};
use crate::{ParseLimits, SyntaxError};

/// Resource limits of one runtime (phase-4 design §14.1).
#[derive(Clone, Debug)]
pub struct RuntimeLimits {
    /// Heap budget in bytes (estimated). Exceeding it after a collection terminates the
    /// running script.
    pub max_heap_bytes: usize,
    /// Deepest JavaScript call stack (frames).
    pub max_frames: usize,
    /// Deepest nesting of builtin → JavaScript calls (each uses Rust stack).
    pub max_native_depth: u32,
    /// Most registers (values) on the register stack.
    pub max_registers: usize,
    /// Interpreter safepoints (back-edges, calls, returns) before termination; `None` for
    /// no limit.
    pub max_steps: Option<u64>,
    /// Collect garbage at every safepoint (tests).
    pub gc_stress: bool,
    /// Parser limits for scripts, `eval` and `Function`.
    pub parse: ParseLimits,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        RuntimeLimits {
            max_heap_bytes: 256 * 1024 * 1024,
            max_frames: 10_000,
            // About 15 KB of stack per level in a debug build: 48 fit a 1 MiB thread with a
            // quarter to spare on every CI platform (64 overflowed on macOS arm64).
            max_native_depth: 48,
            max_registers: 1 << 20,
            max_steps: None,
            gc_stress: false,
            parse: ParseLimits::default(),
        }
    }
}

/// Why a script was stopped without a catchable exception.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Termination {
    /// The interrupt flag was set.
    Interrupted,
    /// `max_steps` safepoints were reached.
    StepLimit,
    /// The heap budget was exhausted.
    OutOfMemory,
}

/// An abrupt completion inside the engine.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Abrupt {
    Throw(Value),
    Terminate(Termination),
}

pub(crate) type JsResult<T> = Result<T, Abrupt>;

/// Why the entry frame of a run stopped without returning.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Suspend {
    Yield,
    /// `yield*` in a generator: the inner iterator result is passed through.
    YieldRaw,
    Await,
}

/// A queued job (ECMA-262 §9.5): promise reactions and thenable resolution.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Job {
    Reaction {
        reaction: Reaction,
        arg: Value,
        rejected: bool,
    },
    Thenable {
        promise: ObjRef,
        thenable: Value,
        then: Value,
    },
    /// Continue loading modules (dynamic `import()`).
    Modules,
}

/// The result of running a script that did not complete normally.
#[derive(Debug, Clone)]
pub enum EvalError {
    /// The source did not parse (or was too large to compile).
    Syntax(SyntaxError),
    /// An uncaught exception: the value and its `String(value)`-style description.
    Thrown {
        /// The thrown value (valid until the next collection unless it is rooted).
        value: Value,
        /// Description: `name: message` for errors, `String(value)` otherwise.
        message: String,
    },
    /// The script was stopped.
    Terminated(Termination),
}

/// Frequently used property names and the well-known symbols.
pub(crate) struct Names {
    pub(crate) length: StrRef,
    pub(crate) prototype: StrRef,
    pub(crate) constructor: StrRef,
    pub(crate) name: StrRef,
    pub(crate) message: StrRef,
    pub(crate) value: StrRef,
    pub(crate) done: StrRef,
    pub(crate) next: StrRef,
    pub(crate) get: StrRef,
    pub(crate) set: StrRef,
    pub(crate) writable: StrRef,
    pub(crate) enumerable: StrRef,
    pub(crate) configurable: StrRef,
    pub(crate) to_string: StrRef,
    pub(crate) value_of: StrRef,
    pub(crate) callee: StrRef,
    pub(crate) caller: StrRef,
    pub(crate) arguments: StrRef,
    pub(crate) return_: StrRef,
    pub(crate) raw: StrRef,
    pub(crate) to_json: StrRef,
    pub(crate) index: StrRef,
    pub(crate) input: StrRef,
    pub(crate) last_index: StrRef,
    pub(crate) empty: StrRef,
    pub(crate) undefined: StrRef,
    pub(crate) null: StrRef,
    pub(crate) true_: StrRef,
    pub(crate) false_: StrRef,
    pub(crate) object: StrRef,
    pub(crate) function: StrRef,
    pub(crate) number: StrRef,
    pub(crate) string: StrRef,
    pub(crate) boolean: StrRef,
    pub(crate) symbol: StrRef,
    pub(crate) bigint: StrRef,
    pub(crate) default: StrRef,
    pub(crate) proto: StrRef,
    pub(crate) eval: StrRef,
    pub(crate) this_: StrRef,
    pub(crate) new_target: StrRef,
    pub(crate) sym_iterator: SymRef,
    pub(crate) sym_async_iterator: SymRef,
    pub(crate) sym_has_instance: SymRef,
    pub(crate) sym_to_primitive: SymRef,
    pub(crate) sym_to_string_tag: SymRef,
    pub(crate) sym_unscopables: SymRef,
    pub(crate) sym_is_concat_spreadable: SymRef,
    pub(crate) sym_species: SymRef,
    pub(crate) sym_match: SymRef,
    pub(crate) sym_match_all: SymRef,
    pub(crate) sym_replace: SymRef,
    pub(crate) sym_search: SymRef,
    pub(crate) sym_split: SymRef,
}

/// The intrinsic objects of the realm.
pub(crate) struct Intrinsics {
    pub(crate) global: ObjRef,
    pub(crate) object_proto: ObjRef,
    pub(crate) function_proto: ObjRef,
    pub(crate) array_proto: ObjRef,
    pub(crate) string_proto: ObjRef,
    pub(crate) number_proto: ObjRef,
    pub(crate) boolean_proto: ObjRef,
    pub(crate) symbol_proto: ObjRef,
    pub(crate) error_proto: ObjRef,
    pub(crate) type_error_proto: ObjRef,
    pub(crate) range_error_proto: ObjRef,
    pub(crate) reference_error_proto: ObjRef,
    pub(crate) syntax_error_proto: ObjRef,
    pub(crate) eval_error_proto: ObjRef,
    pub(crate) uri_error_proto: ObjRef,
    pub(crate) aggregate_error_proto: ObjRef,
    pub(crate) iterator_proto: ObjRef,
    pub(crate) array_iter_proto: ObjRef,
    pub(crate) string_iter_proto: ObjRef,
    pub(crate) regexp_proto: ObjRef,
    pub(crate) regexp_ctor: ObjRef,
    pub(crate) regexp_string_iter_proto: ObjRef,
    pub(crate) date_proto: ObjRef,
    pub(crate) object_ctor: ObjRef,
    pub(crate) function_ctor: ObjRef,
    pub(crate) array_ctor: ObjRef,
    pub(crate) eval_fn: ObjRef,
    pub(crate) throw_type_error: ObjRef,
    pub(crate) array_values: ObjRef,
    pub(crate) generator_proto: ObjRef,
    pub(crate) async_generator_proto: ObjRef,
    pub(crate) generator_function_proto: ObjRef,
    pub(crate) async_function_proto: ObjRef,
    pub(crate) async_generator_function_proto: ObjRef,
    pub(crate) async_iterator_proto: ObjRef,
    pub(crate) async_from_sync_iter_proto: ObjRef,
    pub(crate) promise_proto: ObjRef,
    pub(crate) promise_ctor: ObjRef,
    pub(crate) map_proto: ObjRef,
    pub(crate) set_proto: ObjRef,
    pub(crate) weakmap_proto: ObjRef,
    pub(crate) weakset_proto: ObjRef,
    pub(crate) weakref_proto: ObjRef,
    pub(crate) finreg_proto: ObjRef,
    pub(crate) map_iter_proto: ObjRef,
    pub(crate) set_iter_proto: ObjRef,
    pub(crate) b3: super::builtins::typed::B3Intrinsics,
}

/// Compiled RegExp programs keyed by (source, flags).
pub(crate) type RegExpCache =
    std::collections::HashMap<(Box<[u16]>, Box<[u16]>), std::rc::Rc<crate::regexp::Regex>>;

/// One JavaScript runtime: heap, realm, stacks and limits.
pub struct Runtime {
    pub(crate) heap: Heap,
    pub(crate) stack: Vec<Value>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) scope_roots: Vec<Value>,
    /// The module map.
    pub(crate) modules: super::module::Modules,
    pub(crate) names: Names,
    pub(crate) intr: Intrinsics,
    pub(crate) limits: RuntimeLimits,
    pub(crate) interrupt: Arc<AtomicBool>,
    /// A second stop flag the embedder owns and the runtime never clears
    /// ([`Runtime::set_kill_switch`]).
    pub(crate) kill: Option<Arc<AtomicBool>>,
    /// Clock and time zone of `Date`.
    pub(crate) date_host: Box<dyn super::builtins::date::DateHost>,
    /// Compiled patterns by (source, flags), shared by RegExp objects (bounded).
    pub(crate) regexp_cache: RegExpCache,
    pub(crate) steps: u64,
    pub(crate) native_depth: u32,
    pub(crate) gc_threshold: usize,
    /// Global declarative record: name → (value, mutable).
    pub(crate) global_lex: HashMap<StrRef, (Value, bool)>,
    /// Symbol registry (`Symbol.for`).
    pub(crate) symbol_registry: HashMap<StrRef, SymRef>,
    pub(crate) rng: u64,
    pub(crate) collections: u64,
    /// Compile nested function bodies on first call (`compile::lazy`); tests turn it off
    /// to compare with eager compilation.
    pub(crate) lazy_compile: bool,
    /// An error from returning out of an entry frame (see `Runtime::run`).
    pub(crate) escaping: Option<Abrupt>,
    /// Output of the test host's `print`.
    pub(crate) printed: Vec<String>,
    /// Set by `yield`/`await` when they suspend the entry frame of a run.
    pub(crate) suspended: Option<Suspend>,
    /// The job queue (promise jobs).
    pub(crate) jobs: VecDeque<Job>,
    /// The embedder's state, host functions, roots and wrapper table (`host.rs`).
    pub(crate) host: super::host::HostSlot,
}

pub(crate) const MIN_GC_THRESHOLD: usize = 1 << 20;

impl Runtime {
    /// A runtime with a fresh realm.
    pub fn new(limits: RuntimeLimits) -> Runtime {
        let mut heap = Heap::default();
        let names = Names::new(&mut heap);
        let seed = {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(0x5EED);
            h.finish() | 1
        };
        // Placeholder intrinsics; `realm::init` fills them before anything runs.
        let z = ObjRef(0);
        let intr = Intrinsics {
            global: z,
            object_proto: z,
            function_proto: z,
            array_proto: z,
            string_proto: z,
            number_proto: z,
            boolean_proto: z,
            symbol_proto: z,
            error_proto: z,
            type_error_proto: z,
            range_error_proto: z,
            reference_error_proto: z,
            syntax_error_proto: z,
            eval_error_proto: z,
            uri_error_proto: z,
            aggregate_error_proto: z,
            iterator_proto: z,
            array_iter_proto: z,
            string_iter_proto: z,
            regexp_proto: z,
            regexp_ctor: z,
            regexp_string_iter_proto: z,
            date_proto: z,
            object_ctor: z,
            function_ctor: z,
            array_ctor: z,
            eval_fn: z,
            throw_type_error: z,
            array_values: z,
            generator_proto: z,
            async_generator_proto: z,
            generator_function_proto: z,
            async_function_proto: z,
            async_generator_function_proto: z,
            async_iterator_proto: z,
            async_from_sync_iter_proto: z,
            promise_proto: z,
            promise_ctor: z,
            map_proto: z,
            set_proto: z,
            weakmap_proto: z,
            weakset_proto: z,
            weakref_proto: z,
            finreg_proto: z,
            map_iter_proto: z,
            set_iter_proto: z,
            b3: Default::default(),
        };
        let mut rt = Runtime {
            heap,
            stack: Vec::new(),
            frames: Vec::new(),
            scope_roots: Vec::new(),
            modules: Default::default(),
            names,
            intr,
            limits,
            interrupt: Arc::new(AtomicBool::new(false)),
            kill: None,
            regexp_cache: std::collections::HashMap::new(),
            date_host: Box::new(super::builtins::date::SystemDateHost),
            steps: 0,
            native_depth: 0,
            gc_threshold: MIN_GC_THRESHOLD,
            global_lex: HashMap::new(),
            symbol_registry: HashMap::new(),
            rng: seed,
            collections: 0,
            lazy_compile: true,
            escaping: None,
            printed: Vec::new(),
            suspended: None,
            jobs: VecDeque::new(),
            host: Default::default(),
        };
        super::realm::init(&mut rt);
        rt.collect_garbage();
        rt
    }

    /// Replace the clock and time zone `Date` uses (the default reads the system clock and
    /// treats local time as UTC).
    pub fn set_date_host(&mut self, host: Box<dyn super::builtins::date::DateHost>) {
        self.date_host = host;
    }

    /// The flag that stops running scripts at the next safepoint (phase-4 design §14.2).
    pub fn interrupt_handle(&self) -> Arc<AtomicBool> {
        self.interrupt.clone()
    }

    /// Also stop at the next safepoint whenever `flag` is set (the browser's "stop script"
    /// button, phase-4 design §10.4). Unlike [`Runtime::interrupt_handle`], entering the
    /// runtime does not clear it: every call terminates until the embedder clears it.
    pub fn set_kill_switch(&mut self, flag: Arc<AtomicBool>) {
        self.kill = Some(flag);
    }

    /// Estimated heap bytes in use.
    pub fn heap_bytes(&self) -> usize {
        self.heap.bytes
    }

    /// Number of collections so far.
    pub fn collections(&self) -> u64 {
        self.collections
    }

    /// Number of keyed own-property lookups (hash or linear search of an object's property
    /// map) made on this thread so far. Inline-cache hits do not look up keys; tests use the
    /// difference across a script to check that.
    pub fn property_lookups(&self) -> u64 {
        super::heap::property_lookups()
    }

    /// Number of shape nodes in the transition tree (tests, diagnostics).
    pub fn shape_count(&self) -> usize {
        self.heap.shapes.len()
    }

    /// Seed `Math.random` (tests).
    pub fn set_random_seed(&mut self, seed: u64) {
        self.rng = seed | 1;
    }

    /// Run `src` as a classic script in the global scope and return its completion value.
    pub fn eval_script(&mut self, src: &str) -> Result<Value, EvalError> {
        self.interrupt.store(false, Ordering::Relaxed);
        self.steps = 0;
        let r = match self.compile_script(src) {
            Ok(f) => self.run_script_code(f),
            Err(e) => return Err(EvalError::Syntax(e)),
        };
        // Microtask checkpoint after the script (the completion value stays rooted).
        let r = match r {
            Ok(v) if self.frames.is_empty() => {
                self.scope_roots.push(v);
                self.run_jobs_inner().map(|()| v)
            }
            other => other,
        };
        self.scope_roots.clear();
        self.finish(r)
    }

    /// Run queued jobs (promise reactions) until the queue is empty: the microtask
    /// checkpoint an embedder performs after each task.
    pub fn run_jobs(&mut self) -> Result<(), EvalError> {
        self.interrupt.store(false, Ordering::Relaxed);
        self.steps = 0;
        let r = self.run_jobs_inner();
        self.scope_roots.clear();
        self.finish(r)
    }

    /// Number of queued jobs.
    pub fn pending_jobs(&self) -> usize {
        self.jobs.len()
    }

    fn finish<T>(&mut self, r: JsResult<T>) -> Result<T, EvalError> {
        match r {
            Ok(v) => Ok(v),
            Err(Abrupt::Throw(v)) => {
                let message = self.describe_exception(v);
                Err(EvalError::Thrown { value: v, message })
            }
            Err(Abrupt::Terminate(t)) => {
                self.jobs.clear();
                Err(EvalError::Terminated(t))
            }
        }
    }

    /// `String(v)` for display, never running user code (objects are described, not
    /// converted).
    pub fn display(&mut self, v: Value) -> String {
        match v.kind() {
            Kind::String(s) => self.rust_string(s),
            Kind::Object(o) => {
                if self.is_error_object(o) {
                    self.describe_exception(v)
                } else if self.is_callable(v) {
                    "function".into()
                } else if matches!(
                    self.heap.obj(o).map(|o| &o.class),
                    Some(ObjClass::Array { .. })
                ) {
                    "[object Array]".into()
                } else {
                    "[object Object]".into()
                }
            }
            Kind::Symbol(s) => {
                let d = self
                    .heap
                    .symbols
                    .get(s.0)
                    .map(|s| s.description)
                    .unwrap_or(Value::UNDEFINED);
                match d.as_string() {
                    Some(d) => format!("Symbol({})", self.rust_string(d)),
                    None => "Symbol()".into(),
                }
            }
            _ => self.primitive_to_string(v),
        }
    }

    /// Compile nested function bodies lazily (the default) or eagerly (measurements).
    #[doc(hidden)]
    pub fn set_lazy_compilation(&mut self, on: bool) {
        self.lazy_compile = on;
    }

    /// Compile every lazily compiled function body that has not run yet (measurements,
    /// tests); returns how many were compiled.
    #[doc(hidden)]
    pub fn compile_pending_functions(&mut self) -> usize {
        super::compile::lazy::compile_all(self)
    }

    /// Collect garbage now.
    pub fn collect_garbage(&mut self) {
        super::gc::collect(self);
    }

    pub(crate) fn describe_exception(&mut self, v: Value) -> String {
        if let Some(o) = v.as_object() {
            if self.is_error_object(o) || self.heap.obj(o).is_some() {
                let name = self.get_raw_data(o, PropKey::Str(self.names.name));
                let msg = self.get_raw_data(o, PropKey::Str(self.names.message));
                let name = name
                    .and_then(Value::as_string)
                    .map(|s| self.rust_string(s))
                    .unwrap_or_else(|| "Error".into());
                let msg = msg
                    .and_then(Value::as_string)
                    .map(|s| self.rust_string(s))
                    .unwrap_or_default();
                return if msg.is_empty() {
                    name
                } else {
                    format!("{name}: {msg}")
                };
            }
        }
        self.display(v)
    }

    /// Value of a data property found on `o` or its prototypes, without calling getters.
    pub(crate) fn get_raw_data(&self, o: ObjRef, key: PropKey) -> Option<Value> {
        let mut cur = Some(o);
        let mut hops = 0;
        while let Some(r) = cur {
            let obj = self.heap.obj(r)?;
            if let Some(p) = obj.props.get(key) {
                return match p.slot {
                    super::heap::Slot::Data(v) => Some(v),
                    super::heap::Slot::Accessor(..) => None,
                };
            }
            cur = obj.proto;
            hops += 1;
            if hops > 10_000 {
                return None;
            }
        }
        None
    }

    pub(crate) fn is_error_object(&self, o: ObjRef) -> bool {
        matches!(self.heap.obj(o).map(|o| &o.class), Some(ObjClass::Error))
    }

    // ---- allocation helpers (results are rooted in the current native scope) ----

    #[inline]
    pub(crate) fn root(&mut self, v: Value) -> Value {
        if !v.is_number() && v.kind() != Kind::Undefined {
            self.scope_roots.push(v);
        }
        v
    }

    pub(crate) fn alloc_obj(&mut self, proto: Option<ObjRef>, class: ObjClass) -> ObjRef {
        let r = self.heap.alloc_object(Object::new(proto, class));
        self.scope_roots.push(Value::object(r));
        r
    }

    pub(crate) fn new_object(&mut self) -> ObjRef {
        let p = self.intr.object_proto;
        self.alloc_obj(Some(p), ObjClass::Ordinary)
    }

    pub(crate) fn new_array(&mut self, items: Vec<Value>) -> ObjRef {
        let p = self.intr.array_proto;
        let len = items.len() as u32;
        self.alloc_obj(
            Some(p),
            ObjClass::Array {
                dense: items,
                length: len,
                length_writable: true,
            },
        )
    }

    pub(crate) fn new_string_units(&mut self, units: Vec<u16>) -> StrRef {
        let r = self.heap.alloc_string(units.into_boxed_slice());
        self.scope_roots.push(Value::string(r));
        r
    }

    pub(crate) fn new_str(&mut self, s: &str) -> Value {
        if s.is_ascii() {
            return Value::string(self.new_ascii_string(s));
        }
        Value::string(self.new_string_units(s.encode_utf16().collect()))
    }

    /// A new (rooted) string of ASCII text, stored as Latin-1 without a UTF-16 detour.
    pub(crate) fn new_ascii_string(&mut self, s: &str) -> StrRef {
        let data = if s.is_ascii() {
            super::jsstr::StrData::Latin1(s.as_bytes().into())
        } else {
            super::jsstr::StrData::from_vec(s.encode_utf16().collect())
        };
        let r = self.heap.alloc_str_data(data);
        self.scope_roots.push(Value::string(r));
        r
    }

    /// Units `a..b` of `s` as a new string (clamped; Latin-1 stays Latin-1).
    pub(crate) fn substring_of(&mut self, s: StrRef, a: usize, b: usize) -> StrRef {
        self.heap.flatten(s);
        if a == 0 && b >= self.heap.str_len(s) {
            return s;
        }
        let data = {
            let v = self.heap.view(s);
            super::jsstr::StrData::from_view(v.slice(a, b))
        };
        let r = self.heap.alloc_str_data(data);
        self.scope_roots.push(Value::string(r));
        r
    }

    pub(crate) fn intern(&mut self, s: &str) -> StrRef {
        self.heap.intern_str(s)
    }

    pub(crate) fn key(&mut self, s: &str) -> PropKey {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.key_from_units(&units)
    }

    pub(crate) fn key_from_units(&mut self, units: &[u16]) -> PropKey {
        if let Some(i) = array_index_of(units) {
            return PropKey::Index(i);
        }
        PropKey::Str(self.heap.intern(units))
    }

    pub(crate) fn rust_string(&self, s: StrRef) -> String {
        match self.heap.view(s) {
            super::jsstr::StrView::Latin1(b) => b.iter().map(|&x| char::from(x)).collect(),
            super::jsstr::StrView::Utf16(u) => String::from_utf16_lossy(&u),
        }
    }

    pub(crate) fn native_fn(&mut self, name: &str, length: u32, f: NativeFn, ctor: bool) -> ObjRef {
        let p = self.intr.function_proto;
        let o = self.alloc_obj(
            Some(p),
            ObjClass::Native(Native {
                f,
                ctor,
                data: Value::UNDEFINED,
            }),
        );
        let len_key = PropKey::Str(self.names.length);
        let name_key = PropKey::Str(self.names.name);
        let name_v = Value::string(self.intern(name));
        self.heap.prop_set(
            o,
            len_key,
            Prop::data(Value::number(length as f64), CONFIGURABLE),
        );
        self.heap
            .prop_set(o, name_key, Prop::data(name_v, CONFIGURABLE));
        o
    }

    /// Define a builtin method on `target` (writable, configurable, not enumerable).
    pub(crate) fn define_method(&mut self, target: ObjRef, name: &str, length: u32, f: NativeFn) {
        let func = self.native_fn(name, length, f, false);
        let key = self.key(name);
        self.put(target, key, Value::object(func), WC);
    }

    pub(crate) fn define_method_sym(
        &mut self,
        target: ObjRef,
        sym: SymRef,
        name: &str,
        length: u32,
        f: NativeFn,
    ) -> ObjRef {
        let func = self.native_fn(name, length, f, false);
        self.put(target, PropKey::Sym(sym), Value::object(func), WC);
        func
    }

    pub(crate) fn define_getter(&mut self, target: ObjRef, key: PropKey, name: &str, f: NativeFn) {
        let func = self.native_fn(&format!("get {name}"), 0, f, false);
        self.heap.prop_set(
            target,
            key,
            Prop {
                slot: super::heap::Slot::Accessor(Value::object(func), Value::UNDEFINED),
                flags: CONFIGURABLE,
            },
        );
    }

    /// Put an own property directly (realm setup; no checks).
    pub(crate) fn put(&mut self, target: ObjRef, key: PropKey, v: Value, flags: u8) {
        self.heap.prop_set(target, key, Prop::data(v, flags));
    }

    pub(crate) fn put_str(&mut self, target: ObjRef, name: &str, v: Value, flags: u8) {
        let key = self.key(name);
        self.put(target, key, v, flags);
    }

    pub(crate) fn next_random(&mut self) -> f64 {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (r >> 11) as f64 / (1u64 << 53) as f64
    }
}

impl Names {
    fn new(heap: &mut Heap) -> Names {
        let mut s = |t: &str| heap.intern_str(t);
        let n = Names {
            length: s("length"),
            prototype: s("prototype"),
            constructor: s("constructor"),
            name: s("name"),
            message: s("message"),
            value: s("value"),
            done: s("done"),
            next: s("next"),
            get: s("get"),
            set: s("set"),
            writable: s("writable"),
            enumerable: s("enumerable"),
            configurable: s("configurable"),
            to_string: s("toString"),
            value_of: s("valueOf"),
            callee: s("callee"),
            caller: s("caller"),
            arguments: s("arguments"),
            return_: s("return"),
            raw: s("raw"),
            to_json: s("toJSON"),
            index: s("index"),
            input: s("input"),
            last_index: s("lastIndex"),
            empty: s(""),
            undefined: s("undefined"),
            null: s("null"),
            true_: s("true"),
            false_: s("false"),
            object: s("object"),
            function: s("function"),
            number: s("number"),
            string: s("string"),
            boolean: s("boolean"),
            symbol: s("symbol"),
            bigint: s("bigint"),
            default: s("default"),
            proto: s("__proto__"),
            eval: s("eval"),
            this_: s("this"),
            new_target: s("new.target"),
            sym_iterator: SymRef(0),
            sym_async_iterator: SymRef(0),
            sym_has_instance: SymRef(0),
            sym_to_primitive: SymRef(0),
            sym_to_string_tag: SymRef(0),
            sym_unscopables: SymRef(0),
            sym_is_concat_spreadable: SymRef(0),
            sym_species: SymRef(0),
            sym_match: SymRef(0),
            sym_match_all: SymRef(0),
            sym_replace: SymRef(0),
            sym_search: SymRef(0),
            sym_split: SymRef(0),
        };
        let mut sym = |d: &str| {
            let desc = heap.intern_str(d);
            heap.alloc_symbol(Value::string(desc))
        };
        Names {
            sym_iterator: sym("Symbol.iterator"),
            sym_async_iterator: sym("Symbol.asyncIterator"),
            sym_has_instance: sym("Symbol.hasInstance"),
            sym_to_primitive: sym("Symbol.toPrimitive"),
            sym_to_string_tag: sym("Symbol.toStringTag"),
            sym_unscopables: sym("Symbol.unscopables"),
            sym_is_concat_spreadable: sym("Symbol.isConcatSpreadable"),
            sym_species: sym("Symbol.species"),
            sym_match: sym("Symbol.match"),
            sym_match_all: sym("Symbol.matchAll"),
            sym_replace: sym("Symbol.replace"),
            sym_search: sym("Symbol.search"),
            sym_split: sym("Symbol.split"),
            ..n
        }
    }

    pub(crate) fn all_strings(&self) -> [StrRef; 41] {
        [
            self.length,
            self.prototype,
            self.constructor,
            self.name,
            self.message,
            self.value,
            self.done,
            self.next,
            self.get,
            self.set,
            self.writable,
            self.enumerable,
            self.configurable,
            self.to_string,
            self.value_of,
            self.callee,
            self.caller,
            self.arguments,
            self.return_,
            self.raw,
            self.to_json,
            self.index,
            self.input,
            self.last_index,
            self.empty,
            self.undefined,
            self.null,
            self.true_,
            self.false_,
            self.object,
            self.function,
            self.number,
            self.string,
            self.boolean,
            self.symbol,
            self.bigint,
            self.default,
            self.proto,
            self.eval,
            self.this_,
            self.new_target,
        ]
    }

    pub(crate) fn all_symbols(&self) -> [SymRef; 13] {
        [
            self.sym_iterator,
            self.sym_async_iterator,
            self.sym_has_instance,
            self.sym_to_primitive,
            self.sym_to_string_tag,
            self.sym_unscopables,
            self.sym_is_concat_spreadable,
            self.sym_species,
            self.sym_match,
            self.sym_match_all,
            self.sym_replace,
            self.sym_search,
            self.sym_split,
        ]
    }
}

impl Intrinsics {
    pub(crate) fn all(&self) -> Vec<ObjRef> {
        vec![
            self.global,
            self.object_proto,
            self.function_proto,
            self.array_proto,
            self.string_proto,
            self.number_proto,
            self.boolean_proto,
            self.symbol_proto,
            self.error_proto,
            self.type_error_proto,
            self.range_error_proto,
            self.reference_error_proto,
            self.syntax_error_proto,
            self.eval_error_proto,
            self.uri_error_proto,
            self.aggregate_error_proto,
            self.iterator_proto,
            self.array_iter_proto,
            self.string_iter_proto,
            self.regexp_proto,
            self.regexp_ctor,
            self.regexp_string_iter_proto,
            self.date_proto,
            self.object_ctor,
            self.function_ctor,
            self.array_ctor,
            self.eval_fn,
            self.throw_type_error,
            self.array_values,
            self.generator_proto,
            self.async_generator_proto,
            self.generator_function_proto,
            self.async_function_proto,
            self.async_generator_function_proto,
            self.async_iterator_proto,
            self.async_from_sync_iter_proto,
            self.promise_proto,
            self.promise_ctor,
            self.map_proto,
            self.set_proto,
            self.weakmap_proto,
            self.weakset_proto,
            self.weakref_proto,
            self.finreg_proto,
            self.map_iter_proto,
            self.set_iter_proto,
        ]
        .into_iter()
        .chain(self.b3.all())
        .collect()
    }
}

/// `CanonicalNumericIndexString` restricted to array indices: "0".."4294967294".
pub(crate) fn array_index_of(units: &[u16]) -> Option<u32> {
    array_index_of_view(&super::jsstr::StrView::from_units(units))
}

/// [`array_index_of`] of a view (any representation).
pub(crate) fn array_index_of_view(units: &super::jsstr::StrView<'_>) -> Option<u32> {
    if units.is_empty() || units.len() > 10 {
        return None;
    }
    if units.len() > 1 && units.unit_at(0) == Some(u16::from(b'0')) {
        return None;
    }
    let mut v: u64 = 0;
    for c in units.iter() {
        if !(0x30..=0x39).contains(&c) {
            return None;
        }
        v = v * 10 + (c - 0x30) as u64;
    }
    if v < u32::MAX as u64 {
        Some(v as u32)
    } else {
        None
    }
}
