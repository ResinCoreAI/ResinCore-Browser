//! The interpreter (phase-4 design §5.2): JavaScript → JavaScript calls push a [`Frame`] and
//! stay in one loop; builtins → JavaScript calls nest a loop, bounded by
//! `RuntimeLimits::max_native_depth`.

use std::rc::Rc;
use std::sync::atomic::Ordering;

use super::bytecode::{
    BinOp, CodeKind, ErrKind, Flavor, Op, RESUME_RETURN, RESUME_THROW, Reg, UnOp,
};
use super::heap::{CONFIGURABLE, Closure, Env, ObjClass, Prop, PropKey, Slot, WC, WEC, WRITABLE};
use super::object::Desc;
use super::ops::ErrorType;
use super::runtime::{Abrupt, JsResult, Runtime, Termination};
use super::value::{CodeRef, EnvRef, Kind, ObjRef, Value};

/// A builtin implemented in Rust.
pub(crate) type NativeFn = fn(&mut Runtime, &CallInfo) -> JsResult<Value>;

/// The arguments of a builtin call (they live on the register stack, so they are rooted).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CallInfo {
    pub(crate) this: Value,
    pub(crate) args_at: usize,
    pub(crate) argc: usize,
    pub(crate) new_target: Value,
    pub(crate) callee: ObjRef,
}

/// One activation of compiled code.
pub(crate) struct Frame {
    pub(crate) code: CodeRef,
    pub(crate) ops: Rc<[Op]>,
    pub(crate) pc: u32,
    pub(crate) base: u32,
    pub(crate) floor: u32,
    pub(crate) args_at: u32,
    pub(crate) argc: u32,
    pub(crate) env: Option<EnvRef>,
    pub(crate) env_depth: u16,
    pub(crate) this: Value,
    pub(crate) new_target: Value,
    pub(crate) callee: Value,
    pub(crate) ret: Reg,
    pub(crate) construct: bool,
    pub(crate) entry: bool,
    pub(crate) kind: CodeKind,
    pub(crate) strict: bool,
    pub(crate) flavor: Flavor,
    /// The generator / async function state object this activation belongs to.
    pub(crate) owner: Option<ObjRef>,
}

/// How an exception left the frames of a run.
pub(crate) enum Unwound {
    /// A handler in a frame of this run takes it.
    Handled,
    /// It escapes the run (the entry frame was popped).
    Escaped,
    /// The entry frame was an async function: its promise is the run's result.
    Returned(Value),
}

impl Runtime {
    #[inline]
    pub(crate) fn arg(&self, ci: &CallInfo, i: usize) -> Value {
        if i < ci.argc {
            self.stack
                .get(ci.args_at + i)
                .copied()
                .unwrap_or(Value::UNDEFINED)
        } else {
            Value::UNDEFINED
        }
    }

    pub(crate) fn args_vec(&self, ci: &CallInfo) -> Vec<Value> {
        self.stack
            .get(ci.args_at..ci.args_at + ci.argc)
            .map(<[Value]>::to_vec)
            .unwrap_or_default()
    }

    #[inline]
    fn reg(&self, base: usize, r: Reg) -> Value {
        self.stack
            .get(base + r as usize)
            .copied()
            .unwrap_or(Value::UNDEFINED)
    }

    #[inline]
    fn set_reg(&mut self, base: usize, r: Reg, v: Value) {
        if let Some(slot) = self.stack.get_mut(base + r as usize) {
            *slot = v;
        }
    }

    /// `Call(F, thisValue, args)` from Rust. The result is rooted in the current scope.
    pub(crate) fn call(&mut self, f: Value, this: Value, args: &[Value]) -> JsResult<Value> {
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let at = self.stack.len();
        self.stack.extend_from_slice(args);
        self.native_depth += 1;
        let r = match self.begin_call(f, this, at, args.len(), Value::UNDEFINED, 0, true, at) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run(),
            Err(e) => Err(e),
        };
        self.suspended = None;
        self.native_depth -= 1;
        self.stack.truncate(at);
        r.map(|v| self.root(v))
    }

    /// `Construct(F, args, newTarget)` from Rust.
    pub(crate) fn construct(
        &mut self,
        f: Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> JsResult<Value> {
        if !self.is_constructor(f) {
            return Err(self.type_error("not a constructor"));
        }
        if self.native_depth >= self.limits.max_native_depth {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let nt = new_target.unwrap_or(f);
        let at = self.stack.len();
        self.stack.extend_from_slice(args);
        self.native_depth += 1;
        let r = match self.begin_call(f, Value::UNDEFINED, at, args.len(), nt, 0, true, at) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run(),
            Err(e) => Err(e),
        };
        self.suspended = None;
        self.native_depth -= 1;
        self.stack.truncate(at);
        r.map(|v| self.root(v))
    }

    /// `OrdinaryCreateFromConstructor`: the prototype for `new_target`, or the fallback.
    pub(crate) fn proto_from_ctor(
        &mut self,
        new_target: Value,
        fallback: ObjRef,
    ) -> JsResult<ObjRef> {
        let Some(nt) = new_target.as_object() else {
            return Ok(fallback);
        };
        let pk = PropKey::Str(self.names.prototype);
        let p = self.get(nt, pk)?;
        Ok(p.as_object().unwrap_or(fallback))
    }

    /// Start a call: builtins run to completion (`Some(result)`); closures push a frame
    /// (`None`) that the loop runs. `new_target` is `undefined` for `[[Call]]`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_call(
        &mut self,
        f: Value,
        this: Value,
        args_at: usize,
        argc: usize,
        new_target: Value,
        ret: Reg,
        entry: bool,
        floor: usize,
    ) -> JsResult<Option<Value>> {
        let construct = !new_target.is_undefined();
        let mut f = f;
        let mut this = this;
        let mut new_target = new_target;
        let mut args_at = args_at;
        let mut argc = argc;
        for _ in 0..100_000 {
            let Some(o) = f.as_object() else {
                return Err(self.not_callable(f));
            };
            let Some(obj) = self.heap.obj(o) else {
                return Err(self.not_callable(f));
            };
            match &obj.class {
                ObjClass::Closure(c) => {
                    let (code_ref, env) = (c.code, c.env);
                    if self.heap.code(code_ref).is_some_and(|c| c.lazy.is_some()) {
                        self.compile_lazy(code_ref)?;
                    }
                    let Some(code) = self.heap.code(code_ref) else {
                        return Err(self.type_error("invalid function"));
                    };
                    let kind = code.kind;
                    let nregs = code.nregs as usize;
                    let nparams = code.nparams as usize;
                    let keeps = code.keeps_args;
                    let strict = code.strict;
                    let flavor = code.flavor;
                    let ops = code.ops.clone();
                    if kind == CodeKind::Unsupported {
                        return Err(self.type_error("this function could not be compiled"));
                    }
                    if !construct && kind.is_class() {
                        return Err(
                            self.type_error("Class constructor cannot be invoked without 'new'")
                        );
                    }
                    if construct && (!kind.is_constructor() || flavor != Flavor::Normal) {
                        return Err(self.type_error("not a constructor"));
                    }
                    if self.frames.len() >= self.limits.max_frames {
                        return Err(self.range_error("Maximum call stack size exceeded"));
                    }
                    if self.stack.len() + nregs + argc > self.limits.max_registers {
                        return Err(self.range_error("Maximum call stack size exceeded"));
                    }
                    let this_v = if construct {
                        if kind == CodeKind::ClassDerived {
                            Value::EMPTY
                        } else {
                            let fallback = self.intr.object_proto;
                            let proto = self.proto_from_ctor(new_target, fallback)?;
                            Value::object(self.alloc_obj(Some(proto), ObjClass::Ordinary))
                        }
                    } else if kind == CodeKind::Arrow || strict {
                        this
                    } else if this.is_nullish() {
                        Value::object(self.intr.global)
                    } else if this.is_object() {
                        this
                    } else {
                        Value::object(self.to_object(this)?)
                    };
                    let base = self.stack.len();
                    self.stack.resize(base + nregs, Value::UNDEFINED);
                    for i in 0..argc.min(nparams) {
                        let v = self
                            .stack
                            .get(args_at + i)
                            .copied()
                            .unwrap_or(Value::UNDEFINED);
                        if let Some(slot) = self.stack.get_mut(base + i) {
                            *slot = v;
                        }
                    }
                    // An async function's promise exists before its parameters are bound.
                    let owner = if flavor == Flavor::Async {
                        Some(self.new_async_state())
                    } else {
                        None
                    };
                    let copy_at = self.stack.len();
                    if keeps {
                        for i in 0..argc {
                            let v = self
                                .stack
                                .get(args_at + i)
                                .copied()
                                .unwrap_or(Value::UNDEFINED);
                            self.stack.push(v);
                        }
                    }
                    self.frames.push(Frame {
                        code: code_ref,
                        ops,
                        pc: 0,
                        base: base as u32,
                        floor: floor as u32,
                        args_at: copy_at as u32,
                        argc: argc as u32,
                        env,
                        env_depth: 0,
                        this: this_v,
                        new_target,
                        callee: f,
                        ret,
                        construct,
                        entry,
                        kind,
                        strict,
                        flavor,
                        owner,
                    });
                    return Ok(None);
                }
                ObjClass::Native(n) => {
                    let n = *n;
                    if construct && !n.ctor {
                        return Err(self.type_error("not a constructor"));
                    }
                    if self.native_depth >= self.limits.max_native_depth + 2 {
                        return Err(self.range_error("Maximum call stack size exceeded"));
                    }
                    let mark = self.scope_roots.len();
                    let ci = CallInfo {
                        this,
                        args_at,
                        argc,
                        new_target,
                        callee: o,
                    };
                    let r = (n.f)(self, &ci);
                    self.scope_roots.truncate(mark);
                    return r.map(Some);
                }
                ObjClass::Bound {
                    target,
                    this: bthis,
                    args,
                } => {
                    let target = *target;
                    let bthis = *bthis;
                    let bargs = args.clone();
                    let at = self.stack.len();
                    self.stack.extend_from_slice(&bargs);
                    for i in 0..argc {
                        let v = self
                            .stack
                            .get(args_at + i)
                            .copied()
                            .unwrap_or(Value::UNDEFINED);
                        self.stack.push(v);
                    }
                    if construct && new_target == f {
                        new_target = Value::object(target);
                    }
                    argc += bargs.len();
                    args_at = at;
                    this = bthis;
                    f = Value::object(target);
                }
                ObjClass::Proxy { callable, ctor, .. } => {
                    let (callable, is_ctor) = (*callable, *ctor);
                    if construct && !is_ctor {
                        return Err(self.type_error("not a constructor"));
                    }
                    if !construct && !callable {
                        return Err(self.not_callable(f));
                    }
                    return self
                        .call_proxy_from_stack(o, this, args_at, argc, new_target, construct)
                        .map(Some);
                }
                _ => return Err(self.not_callable(f)),
            }
        }
        Err(self.range_error("Maximum call stack size exceeded"))
    }

    /// `[[Call]]`/`[[Construct]]` of a proxy whose arguments are on the register stack (kept
    /// out of `begin_call` to keep its frame small).
    #[inline(never)]
    fn call_proxy_from_stack(
        &mut self,
        o: ObjRef,
        this: Value,
        args_at: usize,
        argc: usize,
        new_target: Value,
        construct: bool,
    ) -> JsResult<Value> {
        let end = (args_at + argc).min(self.stack.len());
        let args: Vec<Value> = self.stack.get(args_at..end).unwrap_or(&[]).to_vec();
        if construct {
            self.proxy_construct(o, &args, new_target)
        } else {
            self.proxy_call(o, this, &args)
        }
    }

    fn not_callable(&mut self, f: Value) -> Abrupt {
        let t = self.type_of(f);
        let t = self.rust_string(t);
        let desc = match f.kind() {
            Kind::Undefined => "undefined".to_string(),
            Kind::Null => "null".to_string(),
            Kind::Object(_) => "object".to_string(),
            _ => t,
        };
        self.type_error(&format!("{desc} is not a function"))
    }

    /// Run compiled script code as a new entry frame.
    pub(crate) fn run_script_code(&mut self, code: CodeRef) -> JsResult<Value> {
        let Some(c) = self.heap.code(code) else {
            return Err(self.type_error("invalid script"));
        };
        let nregs = c.nregs as usize;
        let ops = c.ops.clone();
        let strict = c.strict;
        let kind = c.kind;
        let base = self.stack.len();
        self.stack.resize(base + nregs, Value::UNDEFINED);
        self.frames.push(Frame {
            code,
            ops,
            pc: 0,
            base: base as u32,
            floor: base as u32,
            args_at: base as u32,
            argc: 0,
            env: None,
            env_depth: 0,
            this: Value::object(self.intr.global),
            new_target: Value::UNDEFINED,
            callee: Value::UNDEFINED,
            ret: 0,
            construct: false,
            entry: true,
            kind,
            strict,
            flavor: Flavor::Normal,
            owner: None,
        });
        self.native_depth += 1;
        let r = self.run();
        self.suspended = None;
        self.native_depth -= 1;
        self.stack.truncate(base);
        r
    }

    /// Safepoint: step budget, interrupt flag, garbage collection.
    fn safepoint(&mut self, mark: usize) -> JsResult<()> {
        self.steps += 1;
        if let Some(max) = self.limits.max_steps {
            if self.steps > max {
                return Err(Abrupt::Terminate(Termination::StepLimit));
            }
        }
        if self.interrupt.load(Ordering::Relaxed)
            || self
                .kill
                .as_ref()
                .is_some_and(|k| k.load(Ordering::Relaxed))
        {
            return Err(Abrupt::Terminate(Termination::Interrupted));
        }
        if self.limits.gc_stress || self.heap.since_gc > self.gc_threshold {
            self.scope_roots.truncate(mark);
            self.collect_garbage();
            if self.heap.bytes > self.limits.max_heap_bytes {
                return Err(Abrupt::Terminate(Termination::OutOfMemory));
            }
        }
        Ok(())
    }

    /// Budget check for long loops inside builtins (no collection here).
    pub(crate) fn check_native_tick(&mut self) -> JsResult<()> {
        self.steps += 1;
        if let Some(max) = self.limits.max_steps {
            if self.steps > max {
                return Err(Abrupt::Terminate(Termination::StepLimit));
            }
        }
        if self.interrupt.load(Ordering::Relaxed)
            || self
                .kill
                .as_ref()
                .is_some_and(|k| k.load(Ordering::Relaxed))
        {
            return Err(Abrupt::Terminate(Termination::Interrupted));
        }
        if self.heap.bytes > self.limits.max_heap_bytes.saturating_mul(2) {
            return Err(Abrupt::Terminate(Termination::OutOfMemory));
        }
        Ok(())
    }

    /// Run frames until the innermost entry frame returns.
    pub(crate) fn run(&mut self) -> JsResult<Value> {
        let mark = self.scope_roots.len();
        loop {
            match self.exec(mark) {
                Ok(v) => {
                    if let Some(e) = self.escaping.take() {
                        return Err(e);
                    }
                    return Ok(v);
                }
                Err(Abrupt::Throw(exc)) => match self.unwind(exc) {
                    Unwound::Handled => {}
                    Unwound::Escaped => return Err(Abrupt::Throw(exc)),
                    Unwound::Returned(v) => return Ok(v),
                },
                Err(t @ Abrupt::Terminate(_)) => {
                    // Pop every frame of this run, including the entry frame.
                    while let Some(f) = self.frames.pop() {
                        self.stack.truncate(f.floor as usize);
                        if f.entry {
                            break;
                        }
                    }
                    return Err(t);
                }
            }
        }
    }

    /// Find a handler for `exc` in the frames of this run. An async function frame turns it
    /// into the rejection of its promise and returns the promise to its caller.
    pub(crate) fn unwind(&mut self, exc: Value) -> Unwound {
        loop {
            let Some(frame) = self.frames.last() else {
                return Unwound::Escaped;
            };
            let pc = frame.pc.saturating_sub(1);
            let handler = self.heap.code(frame.code).and_then(|c| {
                c.handlers
                    .iter()
                    .find(|h| h.start <= pc && pc < h.end)
                    .copied()
            });
            if let Some(h) = handler {
                let base = frame.base as usize;
                let mut env = frame.env;
                let mut depth = frame.env_depth;
                while depth > h.env_depth {
                    env = env.and_then(|e| self.heap.env(e)).and_then(Env::parent);
                    depth -= 1;
                }
                if let Some(f) = self.frames.last_mut() {
                    f.env = env;
                    f.env_depth = depth;
                    f.pc = h.target;
                }
                self.set_reg(base, h.reg, exc);
                return Unwound::Handled;
            }
            let Some(f) = self.frames.pop() else {
                return Unwound::Escaped;
            };
            self.stack.truncate(f.floor as usize);
            if f.flavor == Flavor::Async {
                if let Some(p) = f.owner.and_then(|g| self.async_state_promise(g)) {
                    self.reject_promise(p, exc);
                    if f.entry {
                        return Unwound::Returned(Value::object(p));
                    }
                    if let Some(caller) = self.frames.last() {
                        let b = caller.base as usize;
                        self.set_reg(b, f.ret, Value::object(p));
                    }
                    return Unwound::Handled;
                }
            }
            if f.entry {
                return Unwound::Escaped;
            }
        }
    }

    fn env_at(&self, env: Option<EnvRef>, hops: u16) -> Option<EnvRef> {
        let mut e = env;
        for _ in 0..hops {
            e = e.and_then(|r| self.heap.env(r)).and_then(Env::parent);
        }
        e
    }

    fn env_slot(&self, env: Option<EnvRef>, hops: u16, slot: u16) -> Value {
        match self.env_at(env, hops).and_then(|e| self.heap.env(e)) {
            Some(Env::Decl { slots, .. }) => slots
                .get(slot as usize)
                .copied()
                .unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        }
    }

    fn set_env_slot(&mut self, env: Option<EnvRef>, hops: u16, slot: u16, v: Value) {
        if let Some(e) = self.env_at(env, hops) {
            if let Some(Env::Decl { slots, .. }) = self.heap.env_mut(e) {
                if let Some(s) = slots.get_mut(slot as usize) {
                    *s = v;
                }
            }
        }
    }

    pub(crate) fn const_value(&self, code: CodeRef, idx: u32) -> Value {
        self.heap
            .code(code)
            .and_then(|c| c.consts.get(idx as usize).copied())
            .unwrap_or(Value::UNDEFINED)
    }

    // The cached property and global accesses live out of line: in a debug build every local
    // of the dispatch loop's arms is part of its frame, and that frame is paid once per native
    // re-entry (`RuntimeLimits::max_native_depth` of them must fit a 1 MiB thread).

    /// Compile a lazy function's body on its first call (out of line, like the ops below).
    #[inline(never)]
    fn compile_lazy(&mut self, code_ref: CodeRef) -> JsResult<()> {
        super::compile::lazy::ensure_compiled(self, code_ref)
            .map_err(|msg| self.throw(ErrorType::Syntax, &msg))
    }

    #[inline(never)]
    fn op_get_global(&mut self, code: CodeRef, ic: u16, name: u32) -> JsResult<Value> {
        if let Some(v) = self.ic_global_get(code, ic, name) {
            return Ok(v);
        }
        let v = self.get_global(code, name, false)?;
        self.ic_global_fill(code, ic, name, false);
        Ok(v)
    }

    #[inline(never)]
    fn op_set_global(
        &mut self,
        code: CodeRef,
        ic: u16,
        name: u32,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        if !self.ic_global_set(code, ic, name, v) {
            self.set_global(code, name, v, strict)?;
            self.ic_global_fill(code, ic, name, true);
        }
        Ok(())
    }

    #[inline(never)]
    fn op_get_prop(&mut self, code: CodeRef, ic: u16, name: u32, o: Value) -> JsResult<Value> {
        let recv = o.as_object();
        if let Some(v) = recv.and_then(|r| self.ic_get(code, ic, r)) {
            return Ok(v);
        }
        let key = self.const_key(code, name);
        match recv.and_then(|r| self.ic_get_fill(code, ic, r, key)) {
            Some(v) => Ok(v),
            None => self.get_v(o, key),
        }
    }

    #[inline(never)]
    fn op_set_prop(
        &mut self,
        code: CodeRef,
        ic: u16,
        name: u32,
        o: Value,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        let recv = o.as_object();
        if let Some(r) = recv {
            if self.ic_set(code, ic, r, v) {
                return Ok(());
            }
        }
        let key = self.const_key(code, name);
        let before = recv.and_then(|r| self.ic_set_before(ic, r));
        self.put_v(o, key, v, strict)?;
        if let (Some(r), Some(b)) = (recv, before) {
            self.ic_set_fill(code, ic, r, key, b);
        }
        Ok(())
    }

    fn const_key(&mut self, code: CodeRef, idx: u32) -> PropKey {
        let v = self.const_value(code, idx);
        match v.as_string() {
            Some(s) => self.str_key(s),
            None => PropKey::Str(self.names.empty),
        }
    }

    fn name_string(&self, code: CodeRef, idx: u32) -> String {
        self.const_value(code, idx)
            .as_string()
            .map(|s| self.rust_string(s))
            .unwrap_or_default()
    }

    fn tdz_error(&mut self, code: CodeRef, name: u32) -> Abrupt {
        let n = self.name_string(code, name);
        self.reference_error(&format!("Cannot access '{n}' before initialization"))
    }

    /// The loop. Returns when the entry frame returns; errors are handled by `run`.
    fn exec(&mut self, mark: usize) -> JsResult<Value> {
        loop {
            let Some(frame) = self.frames.last_mut() else {
                return Ok(Value::UNDEFINED);
            };
            let pc = frame.pc as usize;
            let Some(&op) = frame.ops.get(pc) else {
                // Falling off the end returns undefined (the compiler always emits `Ret`).
                let src_undefined = Value::UNDEFINED;
                if let Some(v) = self.do_return(src_undefined)? {
                    return Ok(v);
                }
                continue;
            };
            frame.pc += 1;
            let base = frame.base as usize;
            let code = frame.code;
            match op {
                Op::Const { dst, idx } => {
                    let v = self.const_value(code, idx);
                    self.set_reg(base, dst, v);
                }
                Op::Undef { dst } => self.set_reg(base, dst, Value::UNDEFINED),
                Op::Null { dst } => self.set_reg(base, dst, Value::NULL),
                Op::Bool { dst, v } => self.set_reg(base, dst, Value::bool(v)),
                Op::Empty { dst } => self.set_reg(base, dst, Value::EMPTY),
                Op::Int { dst, v } => self.set_reg(base, dst, Value::number(v as f64)),
                Op::Mov { dst, src } => {
                    let v = self.reg(base, src);
                    self.set_reg(base, dst, v);
                }
                Op::This { dst } => {
                    let t = self
                        .frames
                        .last()
                        .map(|f| f.this)
                        .unwrap_or(Value::UNDEFINED);
                    if t.is_empty() {
                        return Err(self.reference_error(
                            "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                        ));
                    }
                    self.set_reg(base, dst, t);
                }
                Op::SetThis { src } => {
                    // `super()` in an arrow function binds the enclosing constructor's `this`.
                    let v = self.reg(base, src);
                    let idx = self.function_frame().map_or(0, |i| i + 1);
                    let cur = self
                        .frames
                        .get(idx.saturating_sub(1))
                        .map(|f| f.this)
                        .unwrap_or(Value::UNDEFINED);
                    if !cur.is_empty() {
                        return Err(
                            self.reference_error("Super constructor may only be called once")
                        );
                    }
                    if let Some(f) = self.frames.get_mut(idx.saturating_sub(1)) {
                        f.this = v;
                    }
                }
                Op::NewTarget { dst } => {
                    let v = self
                        .frames
                        .last()
                        .map(|f| f.new_target)
                        .unwrap_or(Value::UNDEFINED);
                    self.set_reg(base, dst, v);
                }
                Op::Callee { dst } => {
                    let v = self
                        .frames
                        .last()
                        .map(|f| f.callee)
                        .unwrap_or(Value::UNDEFINED);
                    self.set_reg(base, dst, v);
                }
                Op::PushEnv { slots, desc } => {
                    let parent = self.frames.last().and_then(|f| f.env);
                    let desc = if desc == super::bytecode::NONE {
                        None
                    } else {
                        Some(super::heap::ScopeDescRef { code, index: desc })
                    };
                    let e = self.heap.alloc_env(Env::Decl {
                        parent,
                        slots: vec![Value::EMPTY; slots as usize],
                        desc,
                        extra: Vec::new(),
                    });
                    if let Some(f) = self.frames.last_mut() {
                        f.env = Some(e);
                        f.env_depth = f.env_depth.saturating_add(1);
                    }
                }
                Op::PushWith { obj } => {
                    let v = self.reg(base, obj);
                    let o = self.to_object(v)?;
                    let parent = self.frames.last().and_then(|f| f.env);
                    let e = self.heap.alloc_env(Env::Object {
                        parent,
                        obj: o,
                        with: true,
                    });
                    if let Some(f) = self.frames.last_mut() {
                        f.env = Some(e);
                        f.env_depth = f.env_depth.saturating_add(1);
                    }
                }
                Op::PopEnv => {
                    let cur = self.frames.last().and_then(|f| f.env);
                    let parent = cur.and_then(|e| self.heap.env(e)).and_then(Env::parent);
                    if let Some(f) = self.frames.last_mut() {
                        f.env = parent;
                        f.env_depth = f.env_depth.saturating_sub(1);
                    }
                }
                Op::CopyEnv => {
                    let cur = self.frames.last().and_then(|f| f.env);
                    if let Some(Env::Decl {
                        parent,
                        slots,
                        desc,
                        extra,
                    }) = cur.and_then(|e| self.heap.env(e))
                    {
                        let copy = Env::Decl {
                            parent: *parent,
                            slots: slots.clone(),
                            desc: *desc,
                            extra: extra.clone(),
                        };
                        let e = self.heap.alloc_env(copy);
                        if let Some(f) = self.frames.last_mut() {
                            f.env = Some(e);
                        }
                    }
                }
                Op::GetEnv { dst, hops, slot } => {
                    let env = self.frames.last().and_then(|f| f.env);
                    let v = self.env_slot(env, hops, slot).or_undefined();
                    self.set_reg(base, dst, v);
                }
                Op::GetImport { .. } | Op::ImportCall { .. } | Op::ImportMeta { .. } => {
                    self.exec_module_op(op, base, code)?;
                }
                Op::GetEnvChecked {
                    dst,
                    hops,
                    slot,
                    name,
                } => {
                    let env = self.frames.last().and_then(|f| f.env);
                    let v = self.env_slot(env, hops, slot);
                    if v.is_empty() {
                        return Err(self.tdz_error(code, name));
                    }
                    self.set_reg(base, dst, v);
                }
                Op::SetEnv { src, hops, slot } => {
                    let env = self.frames.last().and_then(|f| f.env);
                    let v = self.reg(base, src);
                    self.set_env_slot(env, hops, slot, v);
                }
                Op::SetEnvChecked {
                    src,
                    hops,
                    slot,
                    name,
                } => {
                    let env = self.frames.last().and_then(|f| f.env);
                    if self.env_slot(env, hops, slot).is_empty() {
                        return Err(self.tdz_error(code, name));
                    }
                    let v = self.reg(base, src);
                    self.set_env_slot(env, hops, slot, v);
                }
                Op::CheckTdz { reg, name } => {
                    if self.reg(base, reg).is_empty() {
                        return Err(self.tdz_error(code, name));
                    }
                }
                Op::ThrowConst { name } => {
                    let n = self.name_string(code, name);
                    return Err(self.type_error(&format!("Assignment to constant variable '{n}'.")));
                }
                Op::GetGlobal { dst, name, ic } => {
                    let v = self.op_get_global(code, ic, name)?;
                    self.set_reg(base, dst, v);
                }
                Op::TypeofGlobal { dst, name } => {
                    let v = self.get_global(code, name, true)?;
                    let t = self.type_of(v);
                    self.set_reg(base, dst, Value::string(t));
                }
                Op::SetGlobal {
                    src,
                    name,
                    strict,
                    ic,
                } => {
                    let v = self.reg(base, src);
                    self.op_set_global(code, ic, name, v, strict)?;
                }
                Op::DeclareGlobal { src, name, kind } => {
                    let v = self.reg(base, src);
                    self.declare_global(code, name, kind, v)?;
                }
                Op::InitGlobalLex { src, name } => {
                    let v = self.reg(base, src);
                    if let Some(s) = self.const_value(code, name).as_string() {
                        if let Some(e) = self.global_lex.get_mut(&s) {
                            e.0 = v;
                        }
                    }
                }
                Op::GetName { dst, name } => {
                    let v = self.get_name(code, name, false)?;
                    self.set_reg(base, dst, v);
                }
                Op::TypeofName { dst, name } => {
                    let v = self.get_name(code, name, true)?;
                    let t = self.type_of(v);
                    self.set_reg(base, dst, Value::string(t));
                }
                Op::SetName { src, name, strict } => {
                    let v = self.reg(base, src);
                    self.set_name(code, name, v, strict)?;
                }
                Op::DeclareName { src, name, kind } => {
                    let v = self.reg(base, src);
                    self.declare_name(code, name, kind, v)?;
                }
                Op::DeleteName { dst, name } => {
                    let r = self.delete_name(code, name)?;
                    self.set_reg(base, dst, Value::bool(r));
                }
                Op::NameThis { dst, name } => {
                    let v = self.name_this(code, name)?;
                    self.set_reg(base, dst, v);
                }
                Op::GetProp { dst, obj, name, ic } => {
                    let o = self.reg(base, obj);
                    let v = self.op_get_prop(code, ic, name, o)?;
                    self.set_reg(base, dst, v);
                }
                Op::SetProp {
                    obj,
                    name,
                    src,
                    strict,
                    ic,
                } => {
                    let o = self.reg(base, obj);
                    let v = self.reg(base, src);
                    self.op_set_prop(code, ic, name, o, v, strict)?;
                }
                Op::GetElem { dst, obj, key } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let v = self.get_elem(o, k)?;
                    self.set_reg(base, dst, v);
                }
                Op::SetElem {
                    obj,
                    key,
                    src,
                    strict,
                } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let v = self.reg(base, src);
                    self.set_elem(o, k, v, strict)?;
                }
                Op::DelElem {
                    dst,
                    obj,
                    key,
                    strict,
                } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let ob = self.to_object(o)?;
                    let pk = self.to_property_key(k)?;
                    let ok = self.delete(ob, pk)?;
                    if !ok && strict {
                        let ks = self.key_display(pk);
                        return Err(self.type_error(&format!("Cannot delete property '{ks}'")));
                    }
                    self.set_reg(base, dst, Value::bool(ok));
                }
                Op::GetSuper { dst, key, this } => {
                    let k = self.reg(base, key);
                    let recv = self.reg(base, this);
                    let pk = self.to_property_key(k)?;
                    let v = match self.super_base()? {
                        Some(p) => self.get_with(p, pk, recv)?,
                        None => {
                            return Err(self.type_error("Cannot read properties of null"));
                        }
                    };
                    self.set_reg(base, dst, v);
                }
                Op::SetSuper { key, src, this } => {
                    let k = self.reg(base, key);
                    let v = self.reg(base, src);
                    let recv = self.reg(base, this);
                    let pk = self.to_property_key(k)?;
                    let strict = self.frames.last().is_some_and(|f| f.strict);
                    let ok = match self.super_base()? {
                        Some(p) => self.set_with(p, pk, v, recv)?,
                        None => return Err(self.type_error("Cannot set properties of null")),
                    };
                    if !ok && strict {
                        let ks = self.key_display(pk);
                        return Err(
                            self.type_error(&format!("Cannot assign to read only property '{ks}'"))
                        );
                    }
                }
                Op::DefineData { obj, key, src } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let v = self.reg(base, src);
                    let pk = self.to_property_key(k)?;
                    if let Some(o) = o.as_object() {
                        self.create_data_property_or_throw(o, pk, v)?;
                    }
                }
                Op::DefineAccessor {
                    obj,
                    key,
                    src,
                    setter,
                    enumerable,
                } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let f = self.reg(base, src);
                    let pk = self.to_property_key(k)?;
                    if let Some(o) = o.as_object() {
                        self.set_home(f, o);
                        let d = Desc {
                            get: if setter { None } else { Some(f) },
                            set: if setter { Some(f) } else { None },
                            enumerable: Some(enumerable),
                            configurable: Some(true),
                            ..Desc::default()
                        };
                        self.define_or_throw(o, pk, d)?;
                    }
                }
                Op::DefineMethod {
                    obj,
                    key,
                    src,
                    enumerable,
                } => {
                    let o = self.reg(base, obj);
                    let k = self.reg(base, key);
                    let f = self.reg(base, src);
                    let pk = self.to_property_key(k)?;
                    if let Some(o) = o.as_object() {
                        self.set_home(f, o);
                        let flags = if enumerable { WEC } else { WC };
                        self.define_or_throw(o, pk, Desc::data(f, flags))?;
                    }
                }
                Op::SetFnName { func, key, prefix } => {
                    let f = self.reg(base, func);
                    let k = self.reg(base, key);
                    self.set_function_name(f, k, prefix)?;
                }
                Op::SetProtoLit { obj, src } => {
                    let o = self.reg(base, obj);
                    let p = self.reg(base, src);
                    if let Some(o) = o.as_object() {
                        if p.is_object() || p == Value::NULL {
                            // A fresh ordinary object: this cannot fail.
                            let _ = self.set_prototype_of(o, p.as_object());
                        }
                    }
                }
                Op::CopyProps { dst, src } => {
                    let d = self.reg(base, dst);
                    let s = self.reg(base, src);
                    if let Some(d) = d.as_object() {
                        self.copy_data_properties(d, s, &[])?;
                    }
                }
                Op::CopyPropsExcept {
                    dst,
                    src,
                    keys,
                    count,
                } => {
                    let d = self.reg(base, dst);
                    let s = self.reg(base, src);
                    let mut excluded = Vec::with_capacity(count as usize);
                    for i in 0..count {
                        let k = self.reg(base, keys + i);
                        excluded.push(self.to_property_key(k)?);
                    }
                    if let Some(d) = d.as_object() {
                        self.copy_data_properties(d, s, &excluded)?;
                    }
                }
                Op::Bin { op, dst, a, b } => {
                    let x = self.reg(base, a);
                    let y = self.reg(base, b);
                    let v = self.binary(op, x, y)?;
                    self.set_reg(base, dst, v);
                }
                Op::Un { op, dst, src } => {
                    let x = self.reg(base, src);
                    let v = self.unary(op, x)?;
                    self.set_reg(base, dst, v);
                }
                Op::Jmp { to } => {
                    if (to as usize) <= pc {
                        self.safepoint(mark)?;
                    }
                    self.jump(to);
                }
                Op::JmpTrue { cond, to } => {
                    let c = self.reg(base, cond);
                    if self.to_boolean(c) {
                        if (to as usize) <= pc {
                            self.safepoint(mark)?;
                        }
                        self.jump(to);
                    }
                }
                Op::JmpFalse { cond, to } => {
                    let c = self.reg(base, cond);
                    if !self.to_boolean(c) {
                        if (to as usize) <= pc {
                            self.safepoint(mark)?;
                        }
                        self.jump(to);
                    }
                }
                Op::JmpNullish { src, to } => {
                    if self.reg(base, src).is_nullish() {
                        self.jump(to);
                    }
                }
                Op::JmpNotNullish { src, to } => {
                    if !self.reg(base, src).is_nullish() {
                        self.jump(to);
                    }
                }
                Op::JmpNotUndef { src, to } => {
                    if !self.reg(base, src).is_undefined() {
                        self.jump(to);
                    }
                }
                Op::Call {
                    dst,
                    callee,
                    this,
                    args,
                    argc,
                } => {
                    self.safepoint(mark)?;
                    let f = self.reg(base, callee);
                    let t = self.reg(base, this);
                    let floor = self.stack.len();
                    if let Some(v) = self.begin_call(
                        f,
                        t,
                        base + args as usize,
                        argc as usize,
                        Value::UNDEFINED,
                        dst,
                        false,
                        floor,
                    )? {
                        self.stack.truncate(floor);
                        self.set_reg(base, dst, v);
                    }
                }
                Op::CallSpread {
                    dst,
                    callee,
                    this,
                    arr,
                } => {
                    self.safepoint(mark)?;
                    let f = self.reg(base, callee);
                    let t = self.reg(base, this);
                    let a = self.reg(base, arr);
                    let list = self.dense_values(a);
                    let floor = self.stack.len();
                    let n = list.len();
                    self.stack.extend(list);
                    match self.begin_call(f, t, floor, n, Value::UNDEFINED, dst, false, floor) {
                        Ok(Some(v)) => {
                            self.stack.truncate(floor);
                            self.set_reg(base, dst, v);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            self.stack.truncate(floor);
                            return Err(e);
                        }
                    }
                }
                Op::CallEval {
                    dst,
                    callee,
                    args,
                    argc,
                } => {
                    self.safepoint(mark)?;
                    let f = self.reg(base, callee);
                    if f == Value::object(self.intr.eval_fn) {
                        let src = if argc > 0 {
                            self.reg(base, args)
                        } else {
                            Value::UNDEFINED
                        };
                        let v = self.direct_eval(src)?;
                        self.set_reg(base, dst, v);
                    } else {
                        let floor = self.stack.len();
                        if let Some(v) = self.begin_call(
                            f,
                            Value::UNDEFINED,
                            base + args as usize,
                            argc as usize,
                            Value::UNDEFINED,
                            dst,
                            false,
                            floor,
                        )? {
                            self.stack.truncate(floor);
                            self.set_reg(base, dst, v);
                        }
                    }
                }
                Op::New {
                    dst,
                    callee,
                    args,
                    argc,
                } => {
                    self.safepoint(mark)?;
                    let f = self.reg(base, callee);
                    if !self.is_constructor(f) {
                        return Err(self.type_error("is not a constructor"));
                    }
                    let floor = self.stack.len();
                    if let Some(v) = self.begin_call(
                        f,
                        Value::UNDEFINED,
                        base + args as usize,
                        argc as usize,
                        f,
                        dst,
                        false,
                        floor,
                    )? {
                        self.stack.truncate(floor);
                        self.set_reg(base, dst, v);
                    }
                }
                Op::NewSpread { dst, callee, arr } => {
                    self.safepoint(mark)?;
                    let f = self.reg(base, callee);
                    if !self.is_constructor(f) {
                        return Err(self.type_error("is not a constructor"));
                    }
                    let a = self.reg(base, arr);
                    let list = self.dense_values(a);
                    let floor = self.stack.len();
                    let n = list.len();
                    self.stack.extend(list);
                    match self.begin_call(f, Value::UNDEFINED, floor, n, f, dst, false, floor) {
                        Ok(Some(v)) => {
                            self.stack.truncate(floor);
                            self.set_reg(base, dst, v);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            self.stack.truncate(floor);
                            return Err(e);
                        }
                    }
                }
                Op::SuperCall { dst, args, argc } => {
                    self.safepoint(mark)?;
                    let (parent, nt) = self.super_constructor()?;
                    let floor = self.stack.len();
                    if let Some(v) = self.begin_call(
                        parent,
                        Value::UNDEFINED,
                        base + args as usize,
                        argc as usize,
                        nt,
                        dst,
                        false,
                        floor,
                    )? {
                        self.stack.truncate(floor);
                        self.set_reg(base, dst, v);
                    }
                }
                Op::SuperCallSpread { dst, arr } => {
                    self.safepoint(mark)?;
                    let (parent, nt) = self.super_constructor()?;
                    let a = self.reg(base, arr);
                    let list = self.dense_values(a);
                    let floor = self.stack.len();
                    let n = list.len();
                    self.stack.extend(list);
                    match self.begin_call(parent, Value::UNDEFINED, floor, n, nt, dst, false, floor)
                    {
                        Ok(Some(v)) => {
                            self.stack.truncate(floor);
                            self.set_reg(base, dst, v);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            self.stack.truncate(floor);
                            return Err(e);
                        }
                    }
                }
                Op::Ret { src } => {
                    self.safepoint(mark)?;
                    let v = self.reg(base, src);
                    if let Some(v) = self.do_return(v)? {
                        return Ok(v);
                    }
                }
                Op::Throw { src } => {
                    let v = self.reg(base, src);
                    return Err(Abrupt::Throw(v));
                }
                Op::ThrowError { kind, msg } => {
                    let m = self.name_string(code, msg);
                    let ty = match kind {
                        ErrKind::Reference => ErrorType::Reference,
                        ErrKind::Syntax => ErrorType::Syntax,
                    };
                    return Err(self.throw(ty, &m));
                }
                Op::NewObject { dst } => {
                    let o = self.new_object();
                    self.set_reg(base, dst, Value::object(o));
                }
                Op::NewArray { dst } => {
                    let o = self.new_array(Vec::new());
                    self.set_reg(base, dst, Value::object(o));
                }
                Op::ArrPush { arr, src } => {
                    let a = self.reg(base, arr);
                    let v = self.reg(base, src);
                    self.array_push_raw(a, v);
                }
                Op::ArrHole { arr } => {
                    let a = self.reg(base, arr);
                    self.array_push_raw(a, Value::EMPTY);
                }
                Op::ArrSpread { arr, src } => {
                    let a = self.reg(base, arr);
                    let s = self.reg(base, src);
                    let items = self.iterate_to_list(s)?;
                    for v in items {
                        self.array_push_raw(a, v);
                    }
                }
                Op::Closure { dst, idx } => {
                    let f = self.make_closure(code, idx)?;
                    self.set_reg(base, dst, f);
                }
                Op::Class {
                    dst,
                    idx,
                    sup,
                    has_super,
                } => {
                    let s = if has_super {
                        Some(self.reg(base, sup))
                    } else {
                        None
                    };
                    let (f, proto) = self.make_class(code, idx, s)?;
                    self.set_reg(base, dst, f);
                    self.set_reg(base, dst + 1, proto);
                }
                Op::RegExp {
                    dst,
                    pattern,
                    flags,
                } => {
                    let p = self.const_value(code, pattern);
                    let fl = self.const_value(code, flags);
                    let v = super::builtins::regexp::create_regexp(self, p, fl)?;
                    self.set_reg(base, dst, v);
                }
                Op::Template { dst, idx } => {
                    let v = self.template_object(code, idx);
                    self.set_reg(base, dst, v);
                }
                Op::Args { dst } => {
                    let v = self.arguments_object();
                    self.set_reg(base, dst, v);
                }
                Op::Rest { dst, from } => {
                    let (at, argc) = self
                        .frames
                        .last()
                        .map(|f| (f.args_at as usize, f.argc as usize))
                        .unwrap_or((0, 0));
                    let items: Vec<Value> = if (from as usize) < argc {
                        self.stack
                            .get(at + from as usize..at + argc)
                            .map(<[Value]>::to_vec)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let a = self.new_array(items);
                    self.set_reg(base, dst, Value::object(a));
                }
                Op::GetIter { dst, src } => {
                    let v = self.reg(base, src);
                    let (it, next) = self.get_iterator(v)?;
                    self.set_reg(base, dst, it);
                    self.set_reg(base, dst + 1, next);
                }
                Op::IterStep { dst, iter, done } => {
                    if self.reg(base, done) == Value::TRUE {
                        self.set_reg(base, dst, Value::UNDEFINED);
                    } else {
                        let it = self.reg(base, iter);
                        let next = self.reg(base, iter + 1);
                        self.set_reg(base, done, Value::TRUE);
                        match self.iterator_step(it, next)? {
                            Some(v) => {
                                self.set_reg(base, dst, v);
                                self.set_reg(base, done, Value::FALSE);
                            }
                            None => self.set_reg(base, dst, Value::UNDEFINED),
                        }
                    }
                }
                Op::IterNext { dst, iter, to } => {
                    let it = self.reg(base, iter);
                    let next = self.reg(base, iter + 1);
                    match self.iterator_step(it, next)? {
                        Some(v) => self.set_reg(base, dst, v),
                        None => self.jump(to),
                    }
                }
                Op::IterClose { iter } => {
                    let it = self.reg(base, iter);
                    self.iterator_close(it)?;
                }
                Op::IterCloseQuiet { iter } => {
                    let it = self.reg(base, iter);
                    self.iterator_close_quiet(it)?;
                }
                Op::ForInStart { dst, src } => {
                    let v = self.reg(base, src);
                    let it = self.for_in_start(v)?;
                    self.set_reg(base, dst, it);
                }
                Op::ForInNext { dst, iter, to } => {
                    let it = self.reg(base, iter);
                    match self.for_in_next(it)? {
                        Some(k) => self.set_reg(base, dst, k),
                        None => self.jump(to),
                    }
                }
                Op::Debugger => {}
                Op::InitialYield
                | Op::Yield { .. }
                | Op::Await { .. }
                | Op::ResumeJump { .. }
                | Op::GetAsyncIter { .. }
                | Op::CheckObject { .. }
                | Op::DelegateCall { .. }
                | Op::AsyncIterClose { .. } => {
                    if let Some(v) = self.exec_suspend_op(op, base)? {
                        return Ok(v);
                    }
                }
                Op::NewPrivateName { .. }
                | Op::PrivateGet { .. }
                | Op::PrivateSet { .. }
                | Op::PrivateIn { .. }
                | Op::DefineField { .. }
                | Op::PrivateMethod { .. }
                | Op::SetFields { .. }
                | Op::SetHome { .. }
                | Op::InitFields { .. } => {
                    self.safepoint(mark)?;
                    self.exec_class_op(op, base, code)?;
                }
            }
            if self.scope_roots.len() > mark + 4096 {
                self.scope_roots.truncate(mark);
            }
        }
    }

    /// Module ops (kept out of `exec` so its frame does not grow).
    #[inline(never)]
    fn exec_module_op(&mut self, op: Op, base: usize, code: CodeRef) -> JsResult<()> {
        match op {
            Op::GetImport {
                dst,
                hops,
                slot,
                name,
            } => {
                let env = self.frames.last().and_then(|f| f.env);
                let v = self.env_slot(env, hops, slot);
                match self.import_value(v) {
                    Ok(v) if !v.is_empty() => self.set_reg(base, dst, v),
                    _ => return Err(self.tdz_error(code, name)),
                }
            }
            Op::ImportCall { dst, src } => {
                let s = self.reg(base, src);
                let p = self.import_call(s)?;
                self.set_reg(base, dst, p);
            }
            Op::ImportMeta { dst } => {
                let v = self.import_meta()?;
                self.set_reg(base, dst, v);
            }
            _ => {}
        }
        Ok(())
    }

    /// Private-name and class-field ops (kept out of `exec` like [`Self::exec_suspend_op`]).
    #[inline(never)]
    fn exec_class_op(&mut self, op: Op, base: usize, code: CodeRef) -> JsResult<()> {
        match op {
            Op::NewPrivateName { dst, name } => {
                let d = self.const_value(code, name);
                let s = self.heap.alloc_private_name(d);
                self.set_reg(base, dst, Value::symbol(s));
            }
            Op::PrivateGet { dst, obj, key } => {
                let (o, k) = (self.reg(base, obj), self.reg(base, key));
                let v = self.private_get(o, k)?;
                self.set_reg(base, dst, v);
            }
            Op::PrivateSet { obj, key, src } => {
                let (o, k, v) = (
                    self.reg(base, obj),
                    self.reg(base, key),
                    self.reg(base, src),
                );
                self.private_set(o, k, v)?;
            }
            Op::PrivateIn { dst, key, obj } => {
                let (k, o) = (self.reg(base, key), self.reg(base, obj));
                let r = self.private_in(k, o)?;
                self.set_reg(base, dst, Value::bool(r));
            }
            Op::DefineField { obj, key, src } => {
                let (o, k, v) = (
                    self.reg(base, obj),
                    self.reg(base, key),
                    self.reg(base, src),
                );
                self.define_field(o, k, v)?;
            }
            Op::PrivateMethod {
                obj,
                key,
                get,
                accessor,
            } => {
                let (o, k, g) = (
                    self.reg(base, obj),
                    self.reg(base, key),
                    self.reg(base, get),
                );
                let s = if accessor {
                    self.reg(base, get + 1)
                } else {
                    Value::UNDEFINED
                };
                self.private_method(o, k, g, s, accessor)?;
            }
            Op::SetFields { ctor, list } => {
                let (c, l) = (self.reg(base, ctor), self.reg(base, list));
                self.set_fields(c, l);
            }
            Op::InitFields { this } => {
                let t = self.reg(base, this);
                self.init_fields(t)?;
            }
            Op::SetHome { func, obj } => {
                let (f, o) = (self.reg(base, func), self.reg(base, obj));
                if let Some(o) = o.as_object() {
                    self.set_home(f, o);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The generator/async ops, kept out of `exec` so that its stack frame (paid once per
    /// native→JS re-entry) stays small. `Some` when the run returns.
    #[inline(never)]
    fn exec_suspend_op(&mut self, op: Op, base: usize) -> JsResult<Option<Value>> {
        match op {
            Op::InitialYield => {
                if let Some(v) = self.initial_yield()? {
                    return Ok(Some(v));
                }
            }
            Op::Yield { dst, src, raw } => {
                let v = self.reg(base, src);
                if let Some(v) = self.suspend_yield(dst, v, raw)? {
                    return Ok(Some(v));
                }
            }
            Op::Await { dst, src } => {
                let v = self.reg(base, src);
                if let Some(v) = self.suspend_await(dst, v)? {
                    return Ok(Some(v));
                }
            }
            Op::ResumeJump { val, to, throws } => {
                let kind = self.reg(base, val + 1).as_number().unwrap_or(0.0) as i32;
                if kind == RESUME_THROW && throws {
                    return Err(Abrupt::Throw(self.reg(base, val)));
                }
                if kind != RESUME_RETURN {
                    self.jump(to);
                }
            }
            Op::GetAsyncIter { dst, src } => {
                let v = self.reg(base, src);
                let (it, next) = self.get_async_iterator(v)?;
                self.set_reg(base, dst, it);
                self.set_reg(base, dst + 1, next);
            }
            Op::CheckObject { src } => {
                let v = self.reg(base, src);
                if !v.is_object() {
                    return Err(self.type_error("Iterator result is not an object"));
                }
            }
            Op::DelegateCall { dst, iter, val, to } => {
                let it = self.reg(base, iter);
                let next = self.reg(base, iter + 1);
                let v = self.reg(base, val);
                let kind = self.reg(base, val + 1).as_number().unwrap_or(0.0) as i32;
                match self.delegate_call(it, next, v, kind)? {
                    Some(r) => self.set_reg(base, dst, r),
                    None => self.jump(to),
                }
            }
            Op::AsyncIterClose { dst, iter, to } => {
                let it = self.reg(base, iter);
                let rk = PropKey::Str(self.names.return_);
                let m = self.get_method(it, rk)?;
                if m.is_undefined() {
                    self.jump(to);
                } else {
                    let r = self.call(m, it, &[])?;
                    self.set_reg(base, dst, r);
                }
            }
            _ => {}
        }
        Ok(None)
    }

    #[inline]
    fn jump(&mut self, to: u32) {
        if let Some(f) = self.frames.last_mut() {
            f.pc = to;
        }
    }

    /// Return from the top frame. `Some(v)` when it was the entry frame.
    fn do_return(&mut self, v: Value) -> JsResult<Option<Value>> {
        let Some(frame) = self.frames.pop() else {
            return Ok(Some(v));
        };
        let mut v = v;
        if frame.construct && !v.is_object() {
            if frame.kind == CodeKind::ClassDerived && !v.is_undefined() {
                self.stack.truncate(frame.floor as usize);
                let e = self.type_error("Derived constructors may only return object or undefined");
                return self.return_error(frame.entry, e);
            }
            v = frame.this;
            if v.is_empty() {
                self.stack.truncate(frame.floor as usize);
                let e = self.reference_error(
                    "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                );
                return self.return_error(frame.entry, e);
            }
        }
        self.stack.truncate(frame.floor as usize);
        if frame.flavor == Flavor::Async {
            if let Some(p) = frame.owner.and_then(|g| self.async_state_promise(g)) {
                self.scope_roots.push(v);
                self.scope_roots.push(Value::object(p));
                if let Err(e) = self.resolve_promise(p, v) {
                    return self.return_error(frame.entry, e);
                }
                v = Value::object(p);
            }
        }
        Ok(self.pass_to_caller(frame.entry, frame.ret, v))
    }

    /// Hand `v` to the caller of a popped frame: the run's result for an entry frame,
    /// otherwise the caller's result register.
    pub(crate) fn pass_to_caller(&mut self, entry: bool, ret: Reg, v: Value) -> Option<Value> {
        if entry {
            return Some(v);
        }
        if let Some(caller) = self.frames.last() {
            let b = caller.base as usize;
            self.set_reg(b, ret, v);
        }
        None
    }

    /// An error raised while returning from a (popped) frame: it is thrown in the caller,
    /// or escapes the run when the popped frame was the entry frame.
    fn return_error(&mut self, entry: bool, e: Abrupt) -> JsResult<Option<Value>> {
        if entry {
            self.escaping = Some(e);
            return Ok(Some(Value::UNDEFINED));
        }
        Err(e)
    }

    pub(crate) fn dense_values(&self, a: Value) -> Vec<Value> {
        match a
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .map(|o| &o.class)
        {
            Some(ObjClass::Array { dense, .. }) => dense.iter().map(|v| v.or_undefined()).collect(),
            _ => Vec::new(),
        }
    }

    fn array_push_raw(&mut self, a: Value, v: Value) {
        if let Some(o) = a.as_object().and_then(|o| self.heap.obj_mut(o)) {
            if let ObjClass::Array { dense, length, .. } = &mut o.class {
                let before = dense.capacity();
                dense.push(v);
                *length = dense.len() as u32;
                let grown = dense.capacity() - before;
                self.heap.charge(grown * 8);
            }
        }
    }

    fn get_elem(&mut self, o: Value, k: Value) -> JsResult<Value> {
        if let (Some(r), Some(n)) = (o.as_object(), k.as_number()) {
            if n >= 0.0 && n.fract() == 0.0 && n < 4_294_967_295.0 {
                if let Some(obj) = self.heap.obj(r) {
                    if let ObjClass::Array { dense, .. } = &obj.class {
                        if let Some(&v) = dense.get(n as usize) {
                            if !v.is_empty() {
                                return Ok(v);
                            }
                        }
                    }
                }
            }
        }
        if o.is_nullish() {
            // The base is checked before the key is converted (no user code runs).
            let pk = self.nullish_base_key(k);
            return self.get_v(o, pk);
        }
        let pk = self.to_property_key(k)?;
        self.get_v(o, pk)
    }

    fn set_elem(&mut self, o: Value, k: Value, v: Value, strict: bool) -> JsResult<()> {
        if let (Some(r), Some(n)) = (o.as_object(), k.as_number()) {
            if n >= 0.0 && n.fract() == 0.0 && n < 4_294_967_295.0 {
                if let Some(obj) = self.heap.obj_mut(r) {
                    if let ObjClass::Array { dense, .. } = &mut obj.class {
                        if let Some(slot) = dense.get_mut(n as usize) {
                            if !slot.is_empty() {
                                *slot = v;
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        if o.is_nullish() {
            let pk = self.nullish_base_key(k);
            return self.put_v(o, pk, v, strict);
        }
        let pk = self.to_property_key(k)?;
        self.put_v(o, pk, v, strict)
    }

    /// A key for the TypeError message of a nullish base, without running user code.
    fn nullish_base_key(&mut self, k: Value) -> PropKey {
        if k.is_object() {
            let s = self.intern("[object]");
            return PropKey::Str(s);
        }
        self.to_property_key(k)
            .unwrap_or(PropKey::Str(self.names.empty))
    }

    fn set_home(&mut self, f: Value, home: ObjRef) {
        if let Some(obj) = f.as_object().and_then(|o| self.heap.obj_mut(o)) {
            if let ObjClass::Closure(c) = &mut obj.class {
                c.home = Some(home);
            }
        }
    }

    /// The object `super.x` looks `x` up on: the home object's prototype.
    fn super_base(&mut self) -> JsResult<Option<ObjRef>> {
        let callee = self
            .frames
            .last()
            .map(|f| f.callee)
            .unwrap_or(Value::UNDEFINED);
        let home = callee
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .and_then(|o| match &o.class {
                ObjClass::Closure(c) => c.home,
                _ => None,
            });
        let Some(home) = home else {
            return Err(self.type_error("'super' keyword unexpected here"));
        };
        self.get_prototype_of(home)
    }

    /// For `super(...)`: the parent constructor and `new.target`.
    fn super_constructor(&mut self) -> JsResult<(Value, Value)> {
        // Arrow functions inside a derived constructor use the constructor's frame values.
        let idx = self.function_frame().unwrap_or(0);
        let (callee, nt) = self
            .frames
            .get(idx)
            .map(|f| (f.callee, f.new_target))
            .unwrap_or((Value::UNDEFINED, Value::UNDEFINED));
        let parent = match callee.as_object() {
            Some(o) => self.get_prototype_of(o)?,
            None => None,
        };
        let parent = parent.map(Value::object).unwrap_or(Value::NULL);
        if !self.is_constructor(parent) {
            return Err(self.type_error("Super constructor is not a constructor"));
        }
        Ok((parent, nt))
    }

    pub(crate) fn set_function_name(&mut self, f: Value, key: Value, prefix: u8) -> JsResult<()> {
        let Some(fo) = f.as_object() else {
            return Ok(());
        };
        let nk = PropKey::Str(self.names.name);
        // Only replace the default empty name.
        match self.heap.obj(fo).and_then(|o| o.props.get(nk)) {
            Some(Prop {
                slot: Slot::Data(v),
                ..
            }) => {
                if let Some(s) = v.as_string() {
                    if !self.heap.str_units(s).is_empty() {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
            }
            Some(_) => return Ok(()),
            None => {}
        }
        let mut name: Vec<u16> = match key.kind() {
            Kind::Symbol(s) => {
                let d = self.heap.symbols.get(s.0).map(|s| s.description);
                match d.and_then(Value::as_string) {
                    Some(d) => {
                        let mut u: Vec<u16> = vec![u16::from(b'[')];
                        self.heap.view(d).push_to(&mut u);
                        u.push(u16::from(b']'));
                        u
                    }
                    None => Vec::new(),
                }
            }
            _ => self.to_units(key)?,
        };
        if prefix != 0 {
            let p = if prefix == 1 { "get " } else { "set " };
            let mut u: Vec<u16> = p.encode_utf16().collect();
            u.append(&mut name);
            name = u;
        }
        let s = self.new_string_units(name);
        self.heap
            .prop_set(fo, nk, Prop::data(Value::string(s), CONFIGURABLE));
        Ok(())
    }

    /// `CopyDataProperties`.
    pub(crate) fn copy_data_properties(
        &mut self,
        target: ObjRef,
        src: Value,
        excluded: &[PropKey],
    ) -> JsResult<()> {
        if src.is_nullish() {
            return Ok(());
        }
        let from = self.to_object(src)?;
        let keys = self.own_keys(from)?;
        for k in keys {
            if excluded.contains(&k) {
                continue;
            }
            if let Some(p) = self.get_own_property(from, k)? {
                if p.enumerable() {
                    let v = self.get(from, k)?;
                    self.create_data_property_or_throw(target, k, v)?;
                }
            }
        }
        Ok(())
    }

    /// An arrow closure's enclosing function ([`Closure::lexical`]), or undefined.
    #[inline(never)]
    fn closure_lexical(&self, f: Value) -> Value {
        match f
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .map(|o| &o.class)
        {
            Some(ObjClass::Closure(c)) => c.lexical,
            _ => Value::UNDEFINED,
        }
    }

    /// The frame whose `this` / `super()` / class fields the current code uses: the current
    /// frame, or for an arrow function the live activation of its enclosing function (an
    /// arrow may be called from anywhere, e.g. `assert.throws(() => super())`).
    #[inline(never)]
    pub(crate) fn function_frame(&self) -> Option<usize> {
        let top = self.frames.len().checked_sub(1)?;
        let f = self.frames.get(top)?;
        if f.kind != CodeKind::Arrow {
            return Some(top);
        }
        let target = self.closure_lexical(f.callee);
        if target.is_object() {
            if let Some(i) = self
                .frames
                .iter()
                .rposition(|fr| fr.kind != CodeKind::Arrow && fr.callee == target)
            {
                return Some(i);
            }
        }
        // Fallback: the nearest non-arrow frame.
        self.frames
            .iter()
            .rposition(|fr| fr.kind != CodeKind::Arrow)
    }

    fn make_closure(&mut self, code: CodeRef, idx: u32) -> JsResult<Value> {
        let child = self
            .heap
            .code(code)
            .and_then(|c| c.children.get(idx as usize).copied());
        let Some(child) = child else {
            return Err(self.type_error("invalid function"));
        };
        let (kind, name, length, flavor) = match self.heap.code(child) {
            Some(c) => (c.kind, c.name, c.length, c.flavor),
            None => return Err(self.type_error("invalid function")),
        };
        let env = self.frames.last().and_then(|f| f.env);
        let lexical = if kind == CodeKind::Arrow {
            match self.frames.last() {
                Some(f) if f.kind == CodeKind::Arrow => self.closure_lexical(f.callee),
                Some(f) => f.callee,
                None => Value::UNDEFINED,
            }
        } else {
            Value::UNDEFINED
        };
        let home = if kind == CodeKind::Arrow {
            let callee = self
                .frames
                .last()
                .map(|f| f.callee)
                .unwrap_or(Value::UNDEFINED);
            callee
                .as_object()
                .and_then(|o| self.heap.obj(o))
                .and_then(|o| match &o.class {
                    ObjClass::Closure(c) => c.home,
                    _ => None,
                })
        } else {
            None
        };
        let fp = match flavor {
            Flavor::Normal => self.intr.function_proto,
            Flavor::Generator => self.intr.generator_function_proto,
            Flavor::Async => self.intr.async_function_proto,
            Flavor::AsyncGenerator => self.intr.async_generator_function_proto,
        };
        let f = self.alloc_obj(
            Some(fp),
            ObjClass::Closure(Closure {
                code: child,
                env,
                home,
                fields: Value::UNDEFINED,
                lexical,
            }),
        );
        let lk = PropKey::Str(self.names.length);
        let nk = PropKey::Str(self.names.name);
        let name = if name.is_undefined() {
            Value::string(self.names.empty)
        } else {
            name
        };
        self.put(f, lk, Value::number(length as f64), CONFIGURABLE);
        self.put(f, nk, name, CONFIGURABLE);
        if flavor.is_generator() {
            let gp = if flavor == Flavor::Generator {
                self.intr.generator_proto
            } else {
                self.intr.async_generator_proto
            };
            let proto = self.alloc_obj(Some(gp), ObjClass::Ordinary);
            let pk = PropKey::Str(self.names.prototype);
            self.put(f, pk, Value::object(proto), WRITABLE);
        } else if kind == CodeKind::Normal && flavor == Flavor::Normal {
            let proto = self.new_object();
            let ck = PropKey::Str(self.names.constructor);
            self.put(proto, ck, Value::object(f), WC);
            let pk = PropKey::Str(self.names.prototype);
            self.put(f, pk, Value::object(proto), WRITABLE);
        }
        Ok(Value::object(f))
    }

    fn make_class(
        &mut self,
        code: CodeRef,
        idx: u32,
        sup: Option<Value>,
    ) -> JsResult<(Value, Value)> {
        let (proto_parent, ctor_parent) = match sup {
            None => (Some(self.intr.object_proto), self.intr.function_proto),
            Some(s) if s == Value::NULL => (None, self.intr.function_proto),
            Some(s) => {
                if !self.is_constructor(s) {
                    return Err(self.type_error("Class extends value is not a constructor or null"));
                }
                let so = s.as_object().unwrap_or(self.intr.function_proto);
                let pk = PropKey::Str(self.names.prototype);
                let pp = self.get(so, pk)?;
                if !(pp.is_object() || pp == Value::NULL) {
                    return Err(self
                        .type_error("Class extends value does not have valid prototype property"));
                }
                (pp.as_object(), so)
            }
        };
        let proto = self.alloc_obj(proto_parent, ObjClass::Ordinary);
        let f = self.make_closure(code, idx)?;
        let Some(fo) = f.as_object() else {
            return Err(self.type_error("invalid class"));
        };
        if let Some(o) = self.heap.obj_mut(fo) {
            o.proto = Some(ctor_parent);
            if let ObjClass::Closure(c) = &mut o.class {
                c.home = Some(proto);
            }
        }
        let pk = PropKey::Str(self.names.prototype);
        self.put(fo, pk, Value::object(proto), 0);
        let ck = PropKey::Str(self.names.constructor);
        self.put(proto, ck, f, WC);
        Ok((f, Value::object(proto)))
    }

    fn template_object(&mut self, code: CodeRef, idx: u32) -> Value {
        if let Some(v) = self
            .heap
            .code(code)
            .and_then(|c| c.template_cache.get(idx as usize).copied())
        {
            if v.is_object() {
                return v;
            }
        }
        let site = self
            .heap
            .code(code)
            .and_then(|c| c.templates.get(idx as usize).cloned());
        let Some(site) = site else {
            return Value::UNDEFINED;
        };
        let cooked: Vec<Value> = site
            .cooked
            .iter()
            .map(|&i| {
                if i == super::bytecode::NONE {
                    Value::UNDEFINED
                } else {
                    self.const_value(code, i)
                }
            })
            .collect();
        let raw: Vec<Value> = site
            .raw
            .iter()
            .map(|&i| self.const_value(code, i))
            .collect();
        let raw_arr = self.new_array(raw);
        let cooked_arr = self.new_array(cooked);
        let rk = PropKey::Str(self.names.raw);
        self.put(cooked_arr, rk, Value::object(raw_arr), 0);
        let _ = self.set_integrity_level(raw_arr, true);
        let _ = self.set_integrity_level(cooked_arr, true);
        let v = Value::object(cooked_arr);
        if let Some(c) = self.heap.codes.get_mut(code.0) {
            if let Some(slot) = c.template_cache.get_mut(idx as usize) {
                *slot = v;
            }
        }
        v
    }

    fn arguments_object(&mut self) -> Value {
        let (at, argc, strict, callee, code, env) = self
            .frames
            .last()
            .map(|f| {
                (
                    f.args_at as usize,
                    f.argc as usize,
                    f.strict,
                    f.callee,
                    Some(f.code),
                    f.env,
                )
            })
            .unwrap_or((0, 0, true, Value::UNDEFINED, None, None));
        let map: Vec<u32> = match code.and_then(|c| self.heap.code(c)) {
            Some(c) if !strict && !c.mapped_args.is_empty() => (0..argc)
                .map(|i| c.mapped_args.get(i).copied().unwrap_or(u32::MAX))
                .collect(),
            _ => Vec::new(),
        };
        let class = if map.iter().any(|&s| s != u32::MAX) {
            ObjClass::Arguments { env, map }
        } else {
            ObjClass::Arguments {
                env: None,
                map: Vec::new(),
            }
        };
        let op = self.intr.object_proto;
        let o = self.alloc_obj(Some(op), class);
        for i in 0..argc {
            let v = self.stack.get(at + i).copied().unwrap_or(Value::UNDEFINED);
            self.put(o, PropKey::Index(i as u32), v, WEC);
        }
        let lk = PropKey::Str(self.names.length);
        self.put(o, lk, Value::number(argc as f64), WC);
        let ik = PropKey::Sym(self.names.sym_iterator);
        let av = Value::object(self.intr.array_values);
        self.put(o, ik, av, WC);
        let ck = PropKey::Str(self.names.callee);
        if strict {
            let t = Value::object(self.intr.throw_type_error);
            self.heap.prop_set(
                o,
                ck,
                Prop {
                    slot: Slot::Accessor(t, t),
                    flags: 0,
                },
            );
        } else {
            self.put(o, ck, callee, WC);
        }
        Value::object(o)
    }

    fn for_in_start(&mut self, v: Value) -> JsResult<Value> {
        let op = self.intr.object_proto;
        if v.is_nullish() {
            let o = self.alloc_obj(
                Some(op),
                ObjClass::ForIn {
                    keys: Vec::new(),
                    pos: 0,
                    obj: Value::UNDEFINED,
                },
            );
            return Ok(Value::object(o));
        }
        let o = self.to_object(v)?;
        let mut keys: Vec<Value> = Vec::new();
        let mut seen: std::collections::HashSet<PropKey> = std::collections::HashSet::new();
        let mut cur = Some(o);
        let mut hops = 0;
        while let Some(r) = cur {
            for k in self.own_keys(r)? {
                if matches!(k, PropKey::Sym(_)) {
                    continue;
                }
                if !seen.insert(k) {
                    continue;
                }
                if let Some(p) = self.get_own_property(r, k)? {
                    if p.enumerable() {
                        let kv = self.key_to_value(k);
                        keys.push(kv);
                    }
                }
            }
            cur = self.get_prototype_of(r)?;
            hops += 1;
            if hops > 100_000 {
                break;
            }
            self.check_native_tick()?;
        }
        let it = self.alloc_obj(
            Some(op),
            ObjClass::ForIn {
                keys,
                pos: 0,
                obj: Value::object(o),
            },
        );
        Ok(Value::object(it))
    }

    fn for_in_next(&mut self, it: Value) -> JsResult<Option<Value>> {
        loop {
            let Some(r) = it.as_object() else {
                return Ok(None);
            };
            let (k, obj) = match self.heap.obj_mut(r).map(|o| &mut o.class) {
                Some(ObjClass::ForIn { keys, pos, obj }) => {
                    let Some(&k) = keys.get(*pos) else {
                        return Ok(None);
                    };
                    *pos += 1;
                    (k, *obj)
                }
                _ => return Ok(None),
            };
            // Skip keys deleted during the iteration.
            if let Some(o) = obj.as_object() {
                let pk = self.to_property_key(k)?;
                if !self.has_property(o, pk)? {
                    continue;
                }
            }
            return Ok(Some(k));
        }
    }

    /// Binary operators.
    pub(crate) fn binary(&mut self, op: BinOp, a: Value, b: Value) -> JsResult<Value> {
        if let (Some(x), Some(y)) = (a.as_number(), b.as_number()) {
            let v = match op {
                BinOp::Add => Value::number(x + y),
                BinOp::Sub => Value::number(x - y),
                BinOp::Mul => Value::number(x * y),
                BinOp::Div => Value::number(x / y),
                BinOp::Rem => Value::number(js_rem(x, y)),
                BinOp::Lt => Value::bool(x < y),
                BinOp::Le => Value::bool(x <= y),
                BinOp::Gt => Value::bool(x > y),
                BinOp::Ge => Value::bool(x >= y),
                BinOp::StrictEq | BinOp::Eq => Value::bool(x == y),
                BinOp::StrictNe | BinOp::Ne => Value::bool(x != y),
                _ => return self.binary_slow(op, a, b),
            };
            return Ok(v);
        }
        self.binary_slow(op, a, b)
    }

    fn binary_slow(&mut self, op: BinOp, a: Value, b: Value) -> JsResult<Value> {
        Ok(match op {
            BinOp::Add => self.add(a, b)?,
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::Exp => {
                let (x, y) = match self.numeric_pair(a, b)? {
                    Ok(p) => p,
                    Err((x, y)) => return self.bigint_binary(op, x, y),
                };
                Value::number(match op {
                    BinOp::Sub => x - y,
                    BinOp::Mul => x * y,
                    BinOp::Div => x / y,
                    BinOp::Rem => js_rem(x, y),
                    _ => js_pow(x, y),
                })
            }
            BinOp::Shl
            | BinOp::Shr
            | BinOp::UShr
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor => {
                let (x, y) = match self.numeric_pair(a, b)? {
                    Ok((x, y)) => (super::ops::f64_to_int32(x), super::ops::f64_to_int32(y)),
                    Err((x, y)) => return self.bigint_binary(op, x, y),
                };
                Value::number(match op {
                    BinOp::Shl => x.wrapping_shl(y as u32 & 31) as f64,
                    BinOp::Shr => (x >> (y as u32 & 31)) as f64,
                    BinOp::UShr => ((x as u32) >> (y as u32 & 31)) as f64,
                    BinOp::BitAnd => (x & y) as f64,
                    BinOp::BitOr => (x | y) as f64,
                    _ => (x ^ y) as f64,
                })
            }
            BinOp::StrictEq => Value::bool(self.strict_equals(a, b)),
            BinOp::StrictNe => Value::bool(!self.strict_equals(a, b)),
            BinOp::Eq => Value::bool(self.loose_equals(a, b)?),
            BinOp::Ne => Value::bool(!self.loose_equals(a, b)?),
            BinOp::Lt => Value::bool(self.less_than(a, b, true)? == Some(true)),
            BinOp::Gt => Value::bool(self.less_than(b, a, false)? == Some(true)),
            BinOp::Le => Value::bool(self.less_than(b, a, false)? == Some(false)),
            BinOp::Ge => Value::bool(self.less_than(a, b, true)? == Some(false)),
            BinOp::In => {
                let Some(o) = b.as_object() else {
                    return Err(self.type_error(
                        "Cannot use 'in' operator to search for a key in a non-object",
                    ));
                };
                let k = self.to_property_key(a)?;
                Value::bool(self.has_property(o, k)?)
            }
            BinOp::InstanceOf => Value::bool(self.instance_of(a, b)?),
        })
    }

    /// `ToNumeric` of both operands (left first): two numbers, or two BigInts as `Err`;
    /// a mix throws.
    #[allow(clippy::type_complexity)]
    fn numeric_pair(
        &mut self,
        a: Value,
        b: Value,
    ) -> JsResult<Result<(f64, f64), (super::value::BigRef, super::value::BigRef)>> {
        use super::builtins::bigint::Numeric;
        let x = self.to_numeric(a)?;
        let y = self.to_numeric(b)?;
        match (x, y) {
            (Numeric::Num(x), Numeric::Num(y)) => Ok(Ok((x, y))),
            (Numeric::Big(x), Numeric::Big(y)) => Ok(Err((x, y))),
            _ => Err(self.mix_error()),
        }
    }

    #[inline(never)]
    fn unary_bigint(&mut self, op: UnOp, b: super::value::BigRef) -> JsResult<Value> {
        use super::bignum::BigInt;
        let v = self.heap.big(b);
        let r = match op {
            UnOp::Neg => Ok(v.neg()),
            UnOp::BitNot => Ok(v.not()),
            UnOp::Inc => v.add(&BigInt::from_u64(1)),
            _ => v.sub(&BigInt::from_u64(1)),
        };
        self.bigint_result(r)
    }

    fn unary(&mut self, op: UnOp, x: Value) -> JsResult<Value> {
        if matches!(op, UnOp::Neg | UnOp::BitNot | UnOp::Inc | UnOp::Dec) && x.as_number().is_none()
        {
            use super::builtins::bigint::Numeric;
            return match self.to_numeric(x)? {
                Numeric::Big(b) => self.unary_bigint(op, b),
                Numeric::Num(n) => self.unary(op, Value::number(n)),
            };
        }
        Ok(match op {
            UnOp::Neg => Value::number(-self.to_number(x)?),
            UnOp::ToNumber => match x.as_number() {
                Some(_) => x,
                None => Value::number(self.to_number(x)?),
            },
            UnOp::ToNumeric => match x.as_number() {
                Some(_) => x,
                None => match self.to_numeric(x)? {
                    super::builtins::bigint::Numeric::Num(n) => Value::number(n),
                    super::builtins::bigint::Numeric::Big(b) => Value::bigint(b),
                },
            },
            UnOp::Not => Value::bool(!self.to_boolean(x)),
            UnOp::BitNot => Value::number(!self.to_int32(x)? as f64),
            UnOp::Typeof => Value::string(self.type_of(x)),
            UnOp::Inc => Value::number(self.to_number(x)? + 1.0),
            UnOp::Dec => Value::number(self.to_number(x)? - 1.0),
            UnOp::ToPropertyKey => {
                let k = self.to_property_key(x)?;
                self.key_to_value(k)
            }
            UnOp::ToString => Value::string(self.to_string(x)?),
            UnOp::RequireObjectCoercible => {
                if x.is_nullish() {
                    return Err(self.type_error("Cannot destructure 'undefined' or 'null'"));
                }
                x
            }
        })
    }

    // ---- global and dynamic name resolution ----

    fn name_ref(&self, code: CodeRef, name: u32) -> Option<super::value::StrRef> {
        self.const_value(code, name).as_string()
    }

    fn get_global(&mut self, code: CodeRef, name: u32, typeof_: bool) -> JsResult<Value> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(Value::UNDEFINED);
        };
        self.global_lookup(n, typeof_)
    }

    pub(crate) fn global_lookup(
        &mut self,
        n: super::value::StrRef,
        typeof_: bool,
    ) -> JsResult<Value> {
        if let Some(&(v, _)) = self.global_lex.get(&n) {
            if v.is_empty() {
                let s = self.rust_string(n);
                return Err(
                    self.reference_error(&format!("Cannot access '{s}' before initialization"))
                );
            }
            return Ok(v);
        }
        let g = self.intr.global;
        let key = self.str_key(n);
        // Fast path: own data property.
        if let Some(Prop {
            slot: Slot::Data(v),
            ..
        }) = self.heap.obj(g).and_then(|o| o.props.get(key)).copied()
        {
            return Ok(v);
        }
        if self.has_property(g, key)? {
            return self.get(g, key);
        }
        if typeof_ {
            return Ok(Value::UNDEFINED);
        }
        let s = self.rust_string(n);
        Err(self.reference_error(&format!("{s} is not defined")))
    }

    fn set_global(&mut self, code: CodeRef, name: u32, v: Value, strict: bool) -> JsResult<()> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(());
        };
        self.global_assign(n, v, strict)
    }

    pub(crate) fn global_assign(
        &mut self,
        n: super::value::StrRef,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        if let Some(e) = self.global_lex.get_mut(&n) {
            if e.0.is_empty() {
                let s = self.rust_string(n);
                return Err(
                    self.reference_error(&format!("Cannot access '{s}' before initialization"))
                );
            }
            if !e.1 {
                let s = self.rust_string(n);
                return Err(self.type_error(&format!("Assignment to constant variable '{s}'.")));
            }
            e.0 = v;
            return Ok(());
        }
        let g = self.intr.global;
        let key = self.str_key(n);
        if let Some((cell, flags)) = self.heap.obj_mut(g).and_then(|o| o.props.data_mut(key)) {
            if flags & super::heap::WRITABLE != 0 {
                *cell = v;
                return Ok(());
            }
        }
        if strict && !self.has_property(g, key)? {
            let s = self.rust_string(n);
            return Err(self.reference_error(&format!("{s} is not defined")));
        }
        let ok = self.set_with(g, key, v, Value::object(g))?;
        if !ok && strict {
            let s = self.rust_string(n);
            return Err(self.type_error(&format!("Cannot assign to read only property '{s}'")));
        }
        Ok(())
    }

    fn declare_global(&mut self, code: CodeRef, name: u32, kind: u8, v: Value) -> JsResult<()> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(());
        };
        let g = self.intr.global;
        let key = self.str_key(n);
        match kind {
            // Checks (all before any creation).
            4 => {
                if self.global_lex.contains_key(&n) {
                    let s = self.rust_string(n);
                    return Err(self.throw(
                        ErrorType::Syntax,
                        &format!("Identifier '{s}' has already been declared"),
                    ));
                }
            }
            5 => {
                let restricted = self
                    .get_own_property(g, key)?
                    .is_some_and(|p| !p.configurable());
                if self.global_lex.contains_key(&n) || restricted {
                    let s = self.rust_string(n);
                    return Err(self.throw(
                        ErrorType::Syntax,
                        &format!("Identifier '{s}' has already been declared"),
                    ));
                }
            }
            6 => {
                // CanDeclareGlobalFunction
                let ok = match self.get_own_property(g, key)? {
                    None => self.is_extensible(g)?,
                    Some(p) => {
                        p.configurable()
                            || (matches!(p.slot, Slot::Data(_)) && p.writable() && p.enumerable())
                    }
                };
                if !ok {
                    let s = self.rust_string(n);
                    return Err(self.type_error(&format!("Cannot declare global function '{s}'")));
                }
            }
            0 => {
                if self.get_own_property(g, key)?.is_none() && self.is_extensible(g)? {
                    self.define_or_throw(
                        g,
                        key,
                        Desc {
                            value: Some(Value::UNDEFINED),
                            writable: Some(true),
                            enumerable: Some(true),
                            configurable: Some(false),
                            ..Desc::default()
                        },
                    )?;
                }
            }
            1 => {
                let existing = self.get_own_property(g, key)?;
                let d = if existing.is_none_or(|p| p.configurable()) {
                    Desc::data(v, WRITABLE | super::heap::ENUMERABLE)
                } else {
                    Desc {
                        value: Some(v),
                        ..Desc::default()
                    }
                };
                self.define_or_throw(g, key, d)?;
                self.set(g, key, v, false)?;
            }
            2 => {
                self.global_lex.insert(n, (Value::EMPTY, true));
            }
            _ => {
                self.global_lex.insert(n, (Value::EMPTY, false));
            }
        }
        Ok(())
    }

    /// Walk the environment chain for `name`: `(env, slot)` for a declarative binding, the
    /// object for an object environment, or nothing (global).
    fn lookup_name(&mut self, n: super::value::StrRef) -> JsResult<NameLoc> {
        let mut env = self.frames.last().and_then(|f| f.env);
        let key = self.str_key(n);
        let mut hops = 0usize;
        while let Some(e) = env {
            hops += 1;
            if hops > 1_000_000 {
                break;
            }
            match self.heap.env(e) {
                Some(Env::Decl {
                    parent,
                    desc,
                    extra,
                    ..
                }) => {
                    let parent = *parent;
                    if let Some(d) = desc {
                        let found = self
                            .heap
                            .code(d.code)
                            .and_then(|c| c.scopes.get(d.index as usize))
                            .and_then(|sd| {
                                sd.slots
                                    .iter()
                                    .position(|s| s.name == n)
                                    .map(|i| (i, sd.slots[i].mode))
                            });
                        if let Some((i, mode)) = found {
                            return Ok(NameLoc::Slot(e, i, mode));
                        }
                    }
                    if let Some(i) = extra.iter().position(|(name, _)| *name == n) {
                        return Ok(NameLoc::Extra(e, i));
                    }
                    env = parent;
                }
                Some(Env::Object { parent, obj, with }) => {
                    let (parent, obj, with) = (*parent, *obj, *with);
                    if self.has_property(obj, key)? {
                        if with {
                            let uk = PropKey::Sym(self.names.sym_unscopables);
                            let u = self.get(obj, uk)?;
                            if let Some(uo) = u.as_object() {
                                let blocked = self.get(uo, key)?;
                                if self.to_boolean(blocked) {
                                    env = parent;
                                    continue;
                                }
                            }
                        }
                        return Ok(NameLoc::Object(obj));
                    }
                    env = parent;
                }
                None => break,
            }
        }
        Ok(NameLoc::Global)
    }

    fn get_name(&mut self, code: CodeRef, name: u32, typeof_: bool) -> JsResult<Value> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(Value::UNDEFINED);
        };
        match self.lookup_name(n)? {
            NameLoc::Slot(e, i, _) => {
                let v = match self.heap.env(e) {
                    Some(Env::Decl { slots, .. }) => {
                        slots.get(i).copied().unwrap_or(Value::UNDEFINED)
                    }
                    _ => Value::UNDEFINED,
                };
                if v.is_empty() {
                    let s = self.rust_string(n);
                    return Err(
                        self.reference_error(&format!("Cannot access '{s}' before initialization"))
                    );
                }
                Ok(v)
            }
            NameLoc::Extra(e, i) => Ok(match self.heap.env(e) {
                Some(Env::Decl { extra, .. }) => {
                    extra.get(i).map(|x| x.1).unwrap_or(Value::UNDEFINED)
                }
                _ => Value::UNDEFINED,
            }),
            NameLoc::Object(o) => {
                let key = self.str_key(n);
                self.get(o, key)
            }
            NameLoc::Global => self.global_lookup(n, typeof_),
        }
    }

    fn set_name(&mut self, code: CodeRef, name: u32, v: Value, strict: bool) -> JsResult<()> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(());
        };
        match self.lookup_name(n)? {
            NameLoc::Slot(e, i, mode) => {
                let cur = match self.heap.env(e) {
                    Some(Env::Decl { slots, .. }) => {
                        slots.get(i).copied().unwrap_or(Value::UNDEFINED)
                    }
                    _ => Value::UNDEFINED,
                };
                if cur.is_empty() {
                    let s = self.rust_string(n);
                    return Err(
                        self.reference_error(&format!("Cannot access '{s}' before initialization"))
                    );
                }
                if mode == 1 || (mode == 2 && strict) {
                    let s = self.rust_string(n);
                    return Err(self.type_error(&format!("Assignment to constant variable '{s}'.")));
                }
                if mode == 2 {
                    return Ok(());
                }
                if let Some(Env::Decl { slots, .. }) = self.heap.env_mut(e) {
                    if let Some(s) = slots.get_mut(i) {
                        *s = v;
                    }
                }
                Ok(())
            }
            NameLoc::Extra(e, i) => {
                if let Some(Env::Decl { extra, .. }) = self.heap.env_mut(e) {
                    if let Some(x) = extra.get_mut(i) {
                        x.1 = v;
                    }
                }
                Ok(())
            }
            NameLoc::Object(o) => {
                let key = self.str_key(n);
                let ok = self.set_with(o, key, v, Value::object(o))?;
                if !ok && strict {
                    let s = self.rust_string(n);
                    return Err(
                        self.type_error(&format!("Cannot assign to read only property '{s}'"))
                    );
                }
                Ok(())
            }
            NameLoc::Global => self.global_assign(n, v, strict),
        }
    }

    /// `var`/function declarations of sloppy direct eval code: into the nearest variable
    /// scope (or the global object). `kind` 0 = var, 1 = function.
    fn declare_name(&mut self, code: CodeRef, name: u32, kind: u8, v: Value) -> JsResult<()> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(());
        };
        let mut env = self.frames.last().and_then(|f| f.env);
        while let Some(e) = env {
            let (parent, is_var, found) = match self.heap.env(e) {
                Some(Env::Decl {
                    parent,
                    desc,
                    extra,
                    ..
                }) => {
                    let sd = desc.and_then(|d| {
                        self.heap
                            .code(d.code)
                            .and_then(|c| c.scopes.get(d.index as usize))
                    });
                    let is_var = sd.is_some_and(|s| s.var_scope);
                    let slot = sd.and_then(|s| s.slots.iter().position(|x| x.name == n));
                    let ex = extra.iter().position(|x| x.0 == n);
                    (*parent, is_var, slot.map(Ok).or(ex.map(Err)))
                }
                Some(Env::Object { parent, .. }) => (*parent, false, None),
                None => break,
            };
            if is_var {
                match found {
                    Some(Ok(i)) => {
                        if kind == 1 {
                            if let Some(Env::Decl { slots, .. }) = self.heap.env_mut(e) {
                                if let Some(s) = slots.get_mut(i) {
                                    *s = v;
                                }
                            }
                        }
                    }
                    Some(Err(i)) => {
                        if kind == 1 {
                            if let Some(Env::Decl { extra, .. }) = self.heap.env_mut(e) {
                                if let Some(x) = extra.get_mut(i) {
                                    x.1 = v;
                                }
                            }
                        }
                    }
                    None => {
                        if let Some(Env::Decl { extra, .. }) = self.heap.env_mut(e) {
                            extra.push((n, if kind == 1 { v } else { Value::UNDEFINED }));
                        }
                    }
                }
                return Ok(());
            }
            env = parent;
        }
        // Global variable scope.
        let g = self.intr.global;
        let key = self.str_key(n);
        if kind == 1 {
            let existing = self.get_own_property(g, key)?;
            let d = if existing.is_none_or(|p| p.configurable()) {
                Desc::data(v, WEC)
            } else {
                Desc {
                    value: Some(v),
                    ..Desc::default()
                }
            };
            self.define_or_throw(g, key, d)?;
        } else if self.get_own_property(g, key)?.is_none() {
            self.define_or_throw(g, key, Desc::data(Value::UNDEFINED, WEC))?;
        }
        Ok(())
    }

    fn delete_name(&mut self, code: CodeRef, name: u32) -> JsResult<bool> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(true);
        };
        match self.lookup_name(n)? {
            NameLoc::Slot(..) => Ok(false),
            NameLoc::Extra(e, i) => {
                if let Some(Env::Decl { extra, .. }) = self.heap.env_mut(e) {
                    if i < extra.len() {
                        extra.remove(i);
                    }
                }
                Ok(true)
            }
            NameLoc::Object(o) => {
                let key = self.str_key(n);
                self.delete(o, key)
            }
            NameLoc::Global => {
                if self.global_lex.contains_key(&n) {
                    return Ok(false);
                }
                let g = self.intr.global;
                let key = self.str_key(n);
                self.delete(g, key)
            }
        }
    }

    fn name_this(&mut self, code: CodeRef, name: u32) -> JsResult<Value> {
        let Some(n) = self.name_ref(code, name) else {
            return Ok(Value::UNDEFINED);
        };
        match self.lookup_name(n)? {
            NameLoc::Object(o) => {
                let is_with = true;
                Ok(if is_with {
                    Value::object(o)
                } else {
                    Value::UNDEFINED
                })
            }
            _ => Ok(Value::UNDEFINED),
        }
    }
}

enum NameLoc {
    Slot(EnvRef, usize, u8),
    Extra(EnvRef, usize),
    Object(ObjRef),
    Global,
}

/// `Number::remainder`.
pub(crate) fn js_rem(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() || x.is_infinite() || y == 0.0 {
        return f64::NAN;
    }
    if y.is_infinite() || x == 0.0 {
        return x;
    }
    let r = x % y;
    if r == 0.0 { 0.0f64.copysign(x) } else { r }
}

/// `Number::exponentiate`.
pub(crate) fn js_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return f64::NAN;
    }
    if y == 0.0 {
        return 1.0;
    }
    if (x == 1.0 || x == -1.0) && y.is_infinite() {
        return f64::NAN;
    }
    x.powf(y)
}
