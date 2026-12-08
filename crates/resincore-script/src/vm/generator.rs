//! Suspendable activations (phase-4 design §9.2 group 2, WP-B1): generators, async
//! functions and async generators.
//!
//! A suspended activation is a [`SavedFrame`]: its registers are copied off the register
//! stack into the generator (or async function state) object, and copied back on top of the
//! stack when it resumes. A resumed activation is always the entry frame of its own run, so
//! `yield`/`await` return straight to the Rust driver that resumed it.

use std::collections::VecDeque;

use super::bytecode::{Flavor, RESUME_NEXT, RESUME_RETURN, RESUME_THROW, Reg};
use super::heap::{
    AsyncGenRequest, CONFIGURABLE, GenData, GenState, Handler, ObjClass, PropKey, SavedFrame,
};
use super::interp::{CallInfo, Frame, Unwound};
use super::runtime::{Abrupt, JsResult, Runtime, Suspend};
use super::value::{ObjRef, Value};

/// `resume_reg` of an activation that has not started (nothing is sent to it).
const NO_RESUME: Reg = Reg::MAX;

/// What a resumed activation did: its value and how it stopped (`None`: it returned).
type Outcome = (Value, Option<Suspend>);

impl Runtime {
    // ---- state objects ----

    /// The hidden state object of a starting async function, with its promise.
    pub(crate) fn new_async_state(&mut self) -> ObjRef {
        let p = self.new_promise();
        self.alloc_obj(
            None,
            ObjClass::AsyncFn {
                frame: None,
                promise: p,
            },
        )
    }

    pub(crate) fn async_state_promise(&self, s: ObjRef) -> Option<ObjRef> {
        match self.heap.obj(s).map(|o| &o.class) {
            Some(ObjClass::AsyncFn { promise, .. }) => Some(*promise),
            _ => None,
        }
    }

    fn gen_data(&mut self, g: ObjRef) -> Option<&mut GenData> {
        match self.heap.obj_mut(g).map(|o| &mut o.class) {
            Some(ObjClass::Generator(d)) => Some(d),
            _ => None,
        }
    }

    fn gen_state(&self, g: ObjRef) -> Option<GenState> {
        match self.heap.obj(g).map(|o| &o.class) {
            Some(ObjClass::Generator(d)) => Some(d.state),
            _ => None,
        }
    }

    fn set_gen_state(&mut self, g: ObjRef, state: GenState) {
        if let Some(d) = self.gen_data(g) {
            d.state = state;
            if state == GenState::Completed {
                d.frame = None;
            }
        }
    }

    fn store_frame(&mut self, owner: ObjRef, saved: SavedFrame) {
        let bytes = saved.regs.len() * 8 + 128;
        match self.heap.obj_mut(owner).map(|o| &mut o.class) {
            Some(ObjClass::Generator(d)) => d.frame = Some(Box::new(saved)),
            Some(ObjClass::AsyncFn { frame, .. }) => *frame = Some(Box::new(saved)),
            _ => {}
        }
        self.heap.charge(bytes);
    }

    fn take_frame(&mut self, owner: ObjRef) -> Option<Box<SavedFrame>> {
        match self.heap.obj_mut(owner).map(|o| &mut o.class) {
            Some(ObjClass::Generator(d)) => d.frame.take(),
            Some(ObjClass::AsyncFn { frame, .. }) => frame.take(),
            _ => None,
        }
    }

    // ---- suspension (called from the interpreter loop) ----

    /// Pop the top frame into a [`SavedFrame`].
    fn save_top(&mut self, resume_reg: Reg, at_await: bool) -> Option<(Frame, SavedFrame)> {
        let f = self.frames.pop()?;
        let base = f.base as usize;
        let regs = self
            .stack
            .get(base..)
            .map(<[Value]>::to_vec)
            .unwrap_or_default();
        self.stack.truncate(f.floor as usize);
        let saved = SavedFrame {
            code: f.code,
            pc: f.pc,
            regs,
            args_rel: f.args_at.saturating_sub(f.base),
            argc: f.argc,
            env: f.env,
            env_depth: f.env_depth,
            this: f.this,
            new_target: f.new_target,
            callee: f.callee,
            kind: f.kind,
            flavor: f.flavor,
            strict: f.strict,
            resume_reg,
            at_await,
        };
        Some((f, saved))
    }

    /// `Op::InitialYield`: create the generator object and return it to the caller.
    pub(crate) fn initial_yield(&mut self) -> JsResult<Option<Value>> {
        let (callee, flavor) = match self.frames.last() {
            Some(f) => (f.callee, f.flavor),
            None => return Ok(None),
        };
        let is_async = flavor == Flavor::AsyncGenerator;
        let fallback = if is_async {
            self.intr.async_generator_proto
        } else {
            self.intr.generator_proto
        };
        let proto = self.proto_from_ctor(callee, fallback)?;
        let g = self.alloc_obj(
            Some(proto),
            ObjClass::Generator(Box::new(GenData {
                state: GenState::Start,
                frame: None,
                is_async,
                queue: VecDeque::new(),
            })),
        );
        let Some((f, saved)) = self.save_top(NO_RESUME, false) else {
            return Ok(None);
        };
        self.store_frame(g, saved);
        Ok(self.pass_to_caller(f.entry, f.ret, Value::object(g)))
    }

    /// `Op::Yield`: suspend the generator, producing `v`.
    pub(crate) fn suspend_yield(
        &mut self,
        dst: Reg,
        v: Value,
        raw: bool,
    ) -> JsResult<Option<Value>> {
        let Some(owner) = self.frames.last().and_then(|f| f.owner) else {
            return Err(self.type_error("yield outside a running generator"));
        };
        let Some((f, saved)) = self.save_top(dst, false) else {
            return Ok(None);
        };
        self.store_frame(owner, saved);
        if f.entry {
            self.suspended = Some(if raw {
                Suspend::YieldRaw
            } else {
                Suspend::Yield
            });
        }
        Ok(self.pass_to_caller(f.entry, f.ret, v))
    }

    /// `Op::Await`: suspend until the promise for `v` settles.
    pub(crate) fn suspend_await(&mut self, dst: Reg, v: Value) -> JsResult<Option<Value>> {
        let Some(owner) = self.frames.last().and_then(|f| f.owner) else {
            return Err(self.type_error("await outside a running async function"));
        };
        let promise = self.promise_resolve_intrinsic(v)?;
        let Some((f, saved)) = self.save_top(dst, true) else {
            return Ok(None);
        };
        self.store_frame(owner, saved);
        self.perform_then(promise, Handler::Await(owner), Handler::Await(owner), None);
        let result = match self.async_state_promise(owner) {
            Some(p) => Value::object(p),
            None => Value::UNDEFINED,
        };
        if f.entry {
            self.suspended = Some(Suspend::Await);
        }
        Ok(self.pass_to_caller(f.entry, f.ret, result))
    }

    // ---- resumption ----

    /// Put `saved` back on the stack as the entry frame of a new run and continue it with
    /// a resumption of `kind` carrying `value`.
    // The frame stays boxed: it goes back into its owner's storage when it cannot resume.
    #[allow(clippy::boxed_local)]
    fn resume_frame(
        &mut self,
        owner: ObjRef,
        saved: Box<SavedFrame>,
        kind: i32,
        value: Value,
    ) -> JsResult<Outcome> {
        if self.native_depth >= self.limits.max_native_depth
            || self.frames.len() >= self.limits.max_frames
            || self.stack.len() + saved.regs.len() > self.limits.max_registers
        {
            // Put it back so the activation is not lost.
            self.store_frame(owner, *saved);
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let floor = self.stack.len();
        let base = floor;
        let ops = match self.heap.code(saved.code) {
            Some(c) => c.ops.clone(),
            None => return Err(self.type_error("invalid generator")),
        };
        self.stack.extend_from_slice(&saved.regs);
        let r = saved.resume_reg as usize;
        let throw_in = if saved.at_await {
            if kind == RESUME_THROW {
                Some(value)
            } else {
                if let Some(s) = self.stack.get_mut(base + r) {
                    *s = value;
                }
                None
            }
        } else if saved.resume_reg != NO_RESUME {
            // After a `yield`: the value and the kind for `ResumeJump`.
            if let Some(s) = self.stack.get_mut(base + r) {
                *s = value;
            }
            if let Some(s) = self.stack.get_mut(base + r + 1) {
                *s = Value::number(kind as f64);
            }
            None
        } else {
            None
        };
        self.frames.push(Frame {
            code: saved.code,
            ops,
            pc: saved.pc,
            base: base as u32,
            floor: floor as u32,
            args_at: (base as u32).saturating_add(saved.args_rel),
            argc: saved.argc,
            env: saved.env,
            env_depth: saved.env_depth,
            this: saved.this,
            new_target: saved.new_target,
            callee: saved.callee,
            ret: 0,
            construct: false,
            entry: true,
            kind: saved.kind,
            strict: saved.strict,
            flavor: saved.flavor,
            owner: Some(owner),
        });
        self.native_depth += 1;
        self.suspended = None;
        let r = match throw_in {
            Some(exc) => match self.unwind(exc) {
                Unwound::Handled => self.run(),
                Unwound::Escaped => Err(Abrupt::Throw(exc)),
                Unwound::Returned(v) => Ok(v),
            },
            None => self.run(),
        };
        let susp = self.suspended.take();
        self.native_depth -= 1;
        self.stack.truncate(floor);
        r.map(|v| (self.root(v), susp))
    }

    /// The reaction job of an `await`: resume the async function or async generator.
    pub(crate) fn await_resume(&mut self, owner: ObjRef, rejected: bool, v: Value) -> JsResult<()> {
        let Some(saved) = self.take_frame(owner) else {
            return Ok(());
        };
        let kind = if rejected { RESUME_THROW } else { RESUME_NEXT };
        let r = self.resume_frame(owner, saved, kind, v);
        if self.gen_state(owner).is_some() {
            self.async_gen_after_run(owner, r)?;
            return self.async_gen_resume_next(owner);
        }
        match r {
            Err(Abrupt::Terminate(t)) => Err(Abrupt::Terminate(t)),
            _ => Ok(()),
        }
    }

    // ---- generators ----

    fn generator_resume(&mut self, this: Value, kind: i32, value: Value) -> JsResult<Value> {
        let g = match this.as_object() {
            Some(g)
                if matches!(self.heap.obj(g).map(|o| &o.class),
                Some(ObjClass::Generator(d)) if !d.is_async) =>
            {
                g
            }
            _ => return Err(self.type_error("not a generator object")),
        };
        let mut state = self.gen_state(g).unwrap_or(GenState::Completed);
        if state == GenState::Executing {
            return Err(self.type_error("Generator is already running"));
        }
        if state == GenState::Start && kind != RESUME_NEXT {
            self.set_gen_state(g, GenState::Completed);
            state = GenState::Completed;
        }
        if state == GenState::Completed {
            return match kind {
                RESUME_THROW => Err(Abrupt::Throw(value)),
                RESUME_RETURN => Ok(self.iter_result(value, true)),
                _ => Ok(self.iter_result(Value::UNDEFINED, true)),
            };
        }
        let Some(saved) = self.take_frame(g) else {
            self.set_gen_state(g, GenState::Completed);
            return Ok(self.iter_result(Value::UNDEFINED, true));
        };
        self.set_gen_state(g, GenState::Executing);
        self.scope_roots.push(Value::object(g));
        match self.resume_frame(g, saved, kind, value) {
            Ok((v, Some(Suspend::YieldRaw))) => {
                self.set_gen_state(g, GenState::Yield);
                Ok(v)
            }
            Ok((v, Some(_))) => {
                self.set_gen_state(g, GenState::Yield);
                Ok(self.iter_result(v, false))
            }
            Ok((v, None)) => {
                self.set_gen_state(g, GenState::Completed);
                Ok(self.iter_result(v, true))
            }
            Err(e) => {
                self.set_gen_state(g, GenState::Completed);
                Err(e)
            }
        }
    }

    /// One step of `yield*`: call the inner iterator's method for the resumption `kind`.
    /// `None`: a `return` resumption and the iterator has no `return` method.
    pub(crate) fn delegate_call(
        &mut self,
        it: Value,
        next: Value,
        v: Value,
        kind: i32,
    ) -> JsResult<Option<Value>> {
        match kind {
            RESUME_THROW => {
                let tk = self.key("throw");
                let m = self.get_method(it, tk)?;
                if m.is_undefined() {
                    // The delegate cannot take the exception: close it, then fail.
                    self.iterator_close(it)?;
                    return Err(self.type_error("The iterator does not provide a 'throw' method"));
                }
                Ok(Some(self.call(m, it, &[v])?))
            }
            RESUME_RETURN => {
                let rk = PropKey::Str(self.names.return_);
                let m = self.get_method(it, rk)?;
                if m.is_undefined() {
                    return Ok(None);
                }
                Ok(Some(self.call(m, it, &[v])?))
            }
            _ => Ok(Some(self.call(next, it, &[v])?)),
        }
    }

    // ---- async iteration ----

    /// `GetIterator(obj, async)`: the async iterator and its `next` method.
    pub(crate) fn get_async_iterator(&mut self, v: Value) -> JsResult<(Value, Value)> {
        let ak = PropKey::Sym(self.names.sym_async_iterator);
        let m = self.get_method(v, ak)?;
        if m.is_undefined() {
            let (it, next) = self.get_iterator(v)?;
            let p = self.intr.async_from_sync_iter_proto;
            let o = self.alloc_obj(Some(p), ObjClass::AsyncFromSyncIter { iter: it, next });
            let nk = PropKey::Str(self.names.next);
            let n = self.get(o, nk)?;
            return Ok((Value::object(o), n));
        }
        let it = self.call(m, v, &[])?;
        if !it.is_object() {
            return Err(
                self.type_error("Result of the Symbol.asyncIterator method is not an object")
            );
        }
        let nk = PropKey::Str(self.names.next);
        let next = self.get_v(it, nk)?;
        Ok((it, next))
    }

    // ---- async generators ----

    fn async_gen_enqueue(&mut self, this: Value, kind: i32, value: Value) -> JsResult<Value> {
        let p = self.new_promise();
        let g = match this.as_object() {
            Some(g)
                if matches!(self.heap.obj(g).map(|o| &o.class),
                Some(ObjClass::Generator(d)) if d.is_async) =>
            {
                g
            }
            _ => {
                let e = self.make_error(super::ops::ErrorType::Type, "not an async generator");
                self.reject_promise(p, e);
                return Ok(Value::object(p));
            }
        };
        if let Some(d) = self.gen_data(g) {
            d.queue.push_back(AsyncGenRequest {
                kind,
                value,
                promise: p,
            });
        }
        self.heap.charge(32);
        if self.gen_state(g) != Some(GenState::Executing) {
            self.async_gen_resume_next(g)?;
        }
        Ok(Value::object(p))
    }

    /// Settle the oldest request: resolve with an iterator result, or reject.
    fn async_gen_settle(&mut self, g: ObjRef, r: Result<(Value, bool), Value>) -> JsResult<()> {
        let req = self.gen_data(g).and_then(|d| d.queue.pop_front());
        let Some(req) = req else {
            return Ok(());
        };
        self.scope_roots.push(Value::object(req.promise));
        match r {
            Ok((v, done)) => {
                let res = self.iter_result(v, done);
                self.resolve_promise(req.promise, res)
            }
            Err(e) => {
                self.reject_promise(req.promise, e);
                Ok(())
            }
        }
    }

    /// `AsyncGeneratorResumeNext`.
    fn async_gen_resume_next(&mut self, g: ObjRef) -> JsResult<()> {
        self.scope_roots.push(Value::object(g));
        for _ in 0..1_000_000 {
            let state = self.gen_state(g).unwrap_or(GenState::Completed);
            if matches!(state, GenState::Executing | GenState::AwaitingReturn) {
                return Ok(());
            }
            let Some(req) = self.gen_data(g).and_then(|d| d.queue.front().copied()) else {
                return Ok(());
            };
            let mut state = state;
            if req.kind != RESUME_NEXT {
                if state == GenState::Start {
                    self.set_gen_state(g, GenState::Completed);
                    state = GenState::Completed;
                }
                if state == GenState::Completed {
                    if req.kind == RESUME_RETURN {
                        self.set_gen_state(g, GenState::AwaitingReturn);
                        match self.promise_resolve_intrinsic(req.value) {
                            Ok(p) => {
                                self.perform_then(
                                    p,
                                    Handler::AsyncGenReturn(g),
                                    Handler::AsyncGenReturn(g),
                                    None,
                                );
                                return Ok(());
                            }
                            Err(Abrupt::Throw(e)) => {
                                self.set_gen_state(g, GenState::Completed);
                                self.async_gen_settle(g, Err(e))?;
                                continue;
                            }
                            Err(t) => return Err(t),
                        }
                    }
                    self.async_gen_settle(g, Err(req.value))?;
                    continue;
                }
            } else if state == GenState::Completed {
                self.async_gen_settle(g, Ok((Value::UNDEFINED, true)))?;
                continue;
            }
            let Some(saved) = self.take_frame(g) else {
                self.set_gen_state(g, GenState::Completed);
                continue;
            };
            self.set_gen_state(g, GenState::Executing);
            let r = self.resume_frame(g, saved, req.kind, req.value);
            self.async_gen_after_run(g, r)?;
            self.check_native_tick()?;
        }
        Ok(())
    }

    /// Record how a resumed async generator stopped and settle the request it answered.
    fn async_gen_after_run(&mut self, g: ObjRef, r: JsResult<Outcome>) -> JsResult<()> {
        match r {
            Ok((_, Some(Suspend::Await))) => Ok(()),
            Ok((v, Some(_))) => {
                self.set_gen_state(g, GenState::Yield);
                self.async_gen_settle(g, Ok((v, false)))
            }
            Ok((v, None)) => {
                self.set_gen_state(g, GenState::Completed);
                self.async_gen_settle(g, Ok((v, true)))
            }
            Err(Abrupt::Throw(e)) => {
                self.set_gen_state(g, GenState::Completed);
                self.async_gen_settle(g, Err(e))
            }
            Err(t) => {
                self.set_gen_state(g, GenState::Completed);
                Err(t)
            }
        }
    }

    /// The reaction of a `return` on a completed async generator.
    pub(crate) fn async_gen_return_settled(
        &mut self,
        g: ObjRef,
        rejected: bool,
        v: Value,
    ) -> JsResult<()> {
        self.set_gen_state(g, GenState::Completed);
        let r = if rejected { Err(v) } else { Ok((v, true)) };
        self.async_gen_settle(g, r)?;
        self.async_gen_resume_next(g)
    }
}

// ---- realm ----

pub(crate) fn init(rt: &mut Runtime) {
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let fp = rt.intr.function_proto;
    // %AsyncIteratorPrototype%
    let aip = rt.intr.async_iterator_proto;
    let ai = rt.names.sym_async_iterator;
    rt.define_method_sym(aip, ai, "[Symbol.asyncIterator]", 0, return_this);

    // Generators.
    let gp = rt.intr.generator_proto;
    rt.define_method(gp, "next", 1, gen_next);
    rt.define_method(gp, "return", 1, gen_return);
    rt.define_method(gp, "throw", 1, gen_throw);
    let t = rt.new_str("Generator");
    rt.put(gp, tag, t, CONFIGURABLE);
    let gfp = rt.intr.generator_function_proto;
    link_function_family(
        rt,
        "GeneratorFunction",
        generator_function_ctor,
        gfp,
        gp,
        true,
    );

    // Async functions.
    let afp = rt.intr.async_function_proto;
    link_function_family(rt, "AsyncFunction", async_function_ctor, afp, fp, false);

    // Async generators.
    let agp = rt.intr.async_generator_proto;
    rt.define_method(agp, "next", 1, async_gen_next);
    rt.define_method(agp, "return", 1, async_gen_return);
    rt.define_method(agp, "throw", 1, async_gen_throw);
    let t = rt.new_str("AsyncGenerator");
    rt.put(agp, tag, t, CONFIGURABLE);
    let agfp = rt.intr.async_generator_function_proto;
    link_function_family(
        rt,
        "AsyncGeneratorFunction",
        async_generator_function_ctor,
        agfp,
        agp,
        true,
    );

    // %AsyncFromSyncIteratorPrototype%
    let asp = rt.intr.async_from_sync_iter_proto;
    rt.define_method(asp, "next", 1, from_sync_next);
    rt.define_method(asp, "return", 1, from_sync_return);
    rt.define_method(asp, "throw", 1, from_sync_throw);
}

/// The constructor and the `prototype` links of `%GeneratorFunction%` and friends.
fn link_function_family(
    rt: &mut Runtime,
    name: &str,
    ctor_fn: super::interp::NativeFn,
    fn_proto: ObjRef,
    instance_proto: ObjRef,
    has_prototype: bool,
) {
    let ctor = rt.native_fn(name, 1, ctor_fn, true);
    let fc = rt.intr.function_ctor;
    if let Some(o) = rt.heap.obj_mut(ctor) {
        o.proto = Some(fc);
    }
    let pk = PropKey::Str(rt.names.prototype);
    rt.put(ctor, pk, Value::object(fn_proto), 0);
    let ck = PropKey::Str(rt.names.constructor);
    rt.put(fn_proto, ck, Value::object(ctor), CONFIGURABLE);
    if has_prototype {
        rt.put(fn_proto, pk, Value::object(instance_proto), CONFIGURABLE);
        rt.put(instance_proto, ck, Value::object(fn_proto), CONFIGURABLE);
    }
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let t = rt.new_str(name);
    rt.put(fn_proto, tag, t, CONFIGURABLE);
}

fn return_this(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

fn gen_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.generator_resume(ci.this, RESUME_NEXT, v)
}

fn gen_return(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.generator_resume(ci.this, RESUME_RETURN, v)
}

fn gen_throw(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.generator_resume(ci.this, RESUME_THROW, v)
}

fn async_gen_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.async_gen_enqueue(ci.this, RESUME_NEXT, v)
}

fn async_gen_return(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.async_gen_enqueue(ci.this, RESUME_RETURN, v)
}

fn async_gen_throw(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    rt.async_gen_enqueue(ci.this, RESUME_THROW, v)
}

fn generator_function_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    super::builtins::function::dynamic_function(rt, ci, Flavor::Generator)
}

fn async_function_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    super::builtins::function::dynamic_function(rt, ci, Flavor::Async)
}

fn async_generator_function_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    super::builtins::function::dynamic_function(rt, ci, Flavor::AsyncGenerator)
}

// ---- %AsyncFromSyncIteratorPrototype% ----

fn from_sync_parts(rt: &Runtime, this: Value) -> Option<(Value, Value)> {
    match this
        .as_object()
        .and_then(|o| rt.heap.obj(o))
        .map(|o| &o.class)
    {
        Some(ObjClass::AsyncFromSyncIter { iter, next }) => Some((*iter, *next)),
        _ => None,
    }
}

/// `AsyncFromSyncIteratorContinuation`: settle a new promise from a sync iterator result.
fn from_sync_continue(rt: &mut Runtime, result: JsResult<Value>) -> JsResult<Value> {
    let p = rt.new_promise();
    let r = result.and_then(|res| {
        let Some(ro) = res.as_object() else {
            return Err(rt.type_error("Iterator result is not an object"));
        };
        let dk = PropKey::Str(rt.names.done);
        let done = rt.get(ro, dk)?;
        let done = rt.to_boolean(done);
        let vk = PropKey::Str(rt.names.value);
        let v = rt.get(ro, vk)?;
        let wrapper = rt.promise_resolve_intrinsic(v)?;
        Ok((wrapper, done))
    });
    match r {
        Ok((wrapper, done)) => {
            let (resolve, reject) = rt.create_resolving_functions(p);
            rt.perform_then(
                wrapper,
                Handler::Unwrap(done),
                Handler::Js(Value::UNDEFINED),
                Some(super::heap::Capability {
                    promise: Value::object(p),
                    resolve,
                    reject,
                }),
            );
        }
        Err(Abrupt::Throw(e)) => rt.reject_promise(p, e),
        Err(t) => return Err(t),
    }
    Ok(Value::object(p))
}

fn from_sync_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some((it, next)) = from_sync_parts(rt, ci.this) else {
        return Err(rt.type_error("not an async-from-sync iterator"));
    };
    let r = if ci.argc > 0 {
        let v = rt.arg(ci, 0);
        rt.call(next, it, &[v])
    } else {
        rt.call(next, it, &[])
    };
    from_sync_continue(rt, r)
}

fn from_sync_return(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some((it, _)) = from_sync_parts(rt, ci.this) else {
        return Err(rt.type_error("not an async-from-sync iterator"));
    };
    let rk = PropKey::Str(rt.names.return_);
    let m = match rt.get_method(it, rk) {
        Ok(m) => m,
        Err(e) => return from_sync_continue(rt, Err(e)),
    };
    let v = rt.arg(ci, 0);
    if m.is_undefined() {
        let p = rt.new_promise();
        let res = rt.iter_result(v, true);
        rt.resolve_promise(p, res)?;
        return Ok(Value::object(p));
    }
    let r = if ci.argc > 0 {
        rt.call(m, it, &[v])
    } else {
        rt.call(m, it, &[])
    };
    from_sync_continue(rt, r)
}

fn from_sync_throw(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some((it, _)) = from_sync_parts(rt, ci.this) else {
        return Err(rt.type_error("not an async-from-sync iterator"));
    };
    let tk = rt.key("throw");
    let m = match rt.get_method(it, tk) {
        Ok(m) => m,
        Err(e) => return from_sync_continue(rt, Err(e)),
    };
    let v = rt.arg(ci, 0);
    if m.is_undefined() {
        // The sync iterator cannot take the exception: close it and reject.
        let p = rt.new_promise();
        let closed = rt.iterator_close(it);
        let e = match closed {
            Err(Abrupt::Throw(e)) => e,
            Err(t) => return Err(t),
            Ok(()) => rt.make_error(
                super::ops::ErrorType::Type,
                "The iterator does not provide a 'throw' method",
            ),
        };
        rt.reject_promise(p, e);
        return Ok(Value::object(p));
    }
    let r = rt.call(m, it, &[v]);
    from_sync_continue(rt, r)
}
