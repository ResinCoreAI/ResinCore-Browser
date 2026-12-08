//! `Promise` (ECMA-262 §27.2) and the job queue: promise reactions, thenable jobs, the
//! capability machinery used by `await` and async generators.

use crate::vm::heap::{
    CONFIGURABLE, Capability, Handler, ObjClass, PromiseData, PromiseState, PropKey, Reaction, WEC,
};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::runtime::{Abrupt, Job, JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let pp = rt.intr.promise_proto;
    let ctor = rt.make_ctor("Promise", 1, promise_ctor, pp);
    rt.intr.promise_ctor = ctor;
    rt.set_global_prop("Promise", Value::object(ctor));
    rt.define_method(ctor, "all", 1, promise_all);
    rt.define_method(ctor, "allSettled", 1, promise_all_settled);
    rt.define_method(ctor, "any", 1, promise_any);
    rt.define_method(ctor, "race", 1, promise_race);
    rt.define_method(ctor, "reject", 1, promise_reject);
    rt.define_method(ctor, "resolve", 1, promise_resolve_static);
    let sp = PropKey::Sym(rt.names.sym_species);
    rt.define_getter(ctor, sp, "[Symbol.species]", species_getter);
    rt.define_method(pp, "then", 2, promise_then);
    rt.define_method(pp, "catch", 1, promise_catch);
    rt.define_method(pp, "finally", 1, promise_finally);
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let t = rt.new_str("Promise");
    rt.put(pp, tag, t, CONFIGURABLE);
}

fn species_getter(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

impl Runtime {
    // ---- internal records ----

    /// The `data` of a builtin function object.
    pub(crate) fn native_data(&self, f: ObjRef) -> Value {
        match self.heap.obj(f).map(|o| &o.class) {
            Some(ObjClass::Native(n)) => n.data,
            _ => Value::UNDEFINED,
        }
    }

    /// A builtin function carrying `data`.
    pub(crate) fn native_with_data(
        &mut self,
        name: &str,
        length: u32,
        f: NativeFn,
        data: Value,
    ) -> ObjRef {
        let o = self.native_fn(name, length, f, false);
        if let Some(ObjClass::Native(n)) = self.heap.obj_mut(o).map(|x| &mut x.class) {
            n.data = data;
        }
        o
    }

    pub(crate) fn new_record(&mut self, items: Vec<Value>) -> ObjRef {
        self.alloc_obj(None, ObjClass::Record(items))
    }

    pub(crate) fn record_get(&self, r: Value, i: usize) -> Value {
        match r
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .map(|o| &o.class)
        {
            Some(ObjClass::Record(v)) => v.get(i).copied().unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        }
    }

    pub(crate) fn record_set(&mut self, r: Value, i: usize, v: Value) {
        if let Some(ObjClass::Record(items)) = r
            .as_object()
            .and_then(|o| self.heap.obj_mut(o))
            .map(|o| &mut o.class)
        {
            if i >= items.len() {
                items.resize(i + 1, Value::UNDEFINED);
            }
            if let Some(s) = items.get_mut(i) {
                *s = v;
            }
        }
    }

    pub(crate) fn record_push(&mut self, r: Value, v: Value) {
        if let Some(ObjClass::Record(items)) = r
            .as_object()
            .and_then(|o| self.heap.obj_mut(o))
            .map(|o| &mut o.class)
        {
            items.push(v);
        }
        self.heap.charge(8);
    }

    pub(crate) fn record_items(&self, r: Value) -> Vec<Value> {
        match r
            .as_object()
            .and_then(|o| self.heap.obj(o))
            .map(|o| &o.class)
        {
            Some(ObjClass::Record(v)) => v.clone(),
            _ => Vec::new(),
        }
    }

    // ---- promises ----

    pub(crate) fn new_promise_with_proto(&mut self, proto: ObjRef) -> ObjRef {
        self.alloc_obj(
            Some(proto),
            ObjClass::Promise(Box::new(PromiseData {
                state: PromiseState::Pending,
                result: Value::UNDEFINED,
                fulfill: Vec::new(),
                reject: Vec::new(),
                handled: false,
            })),
        )
    }

    /// A new pending `%Promise%`.
    pub(crate) fn new_promise(&mut self) -> ObjRef {
        let p = self.intr.promise_proto;
        self.new_promise_with_proto(p)
    }

    pub(crate) fn is_promise(&self, v: Value) -> bool {
        v.as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| matches!(o.class, ObjClass::Promise(_)))
    }

    fn promise_data(&mut self, p: ObjRef) -> Option<&mut PromiseData> {
        match self.heap.obj_mut(p).map(|o| &mut o.class) {
            Some(ObjClass::Promise(d)) => Some(d),
            _ => None,
        }
    }

    /// `CreateResolvingFunctions`.
    pub(crate) fn create_resolving_functions(&mut self, p: ObjRef) -> (Value, Value) {
        let rec = self.new_record(vec![Value::object(p), Value::FALSE]);
        let res = self.native_with_data("", 1, resolve_fn, Value::object(rec));
        let rej = self.native_with_data("", 1, reject_fn, Value::object(rec));
        (Value::object(res), Value::object(rej))
    }

    /// The steps of a promise resolve function after the "already resolved" check. Only a
    /// termination escapes; errors reject the promise.
    pub(crate) fn resolve_promise(&mut self, p: ObjRef, resolution: Value) -> JsResult<()> {
        if resolution == Value::object(p) {
            let e = self.make_error(
                crate::vm::ops::ErrorType::Type,
                "Chaining cycle detected for promise",
            );
            self.reject_promise(p, e);
            return Ok(());
        }
        let Some(ro) = resolution.as_object() else {
            self.fulfill_promise(p, resolution);
            return Ok(());
        };
        let tk = self.key("then");
        let then = match self.get(ro, tk) {
            Ok(t) => t,
            Err(Abrupt::Throw(e)) => {
                self.reject_promise(p, e);
                return Ok(());
            }
            Err(t) => return Err(t),
        };
        if !self.is_callable(then) {
            self.fulfill_promise(p, resolution);
            return Ok(());
        }
        self.enqueue(Job::Thenable {
            promise: p,
            thenable: resolution,
            then,
        });
        Ok(())
    }

    pub(crate) fn enqueue(&mut self, job: Job) {
        self.heap.charge(48);
        self.jobs.push_back(job);
    }

    fn settle(&mut self, p: ObjRef, v: Value, rejected: bool) {
        let Some(d) = self.promise_data(p) else {
            return;
        };
        if d.state != PromiseState::Pending {
            return;
        }
        d.state = if rejected {
            PromiseState::Rejected
        } else {
            PromiseState::Fulfilled
        };
        d.result = v;
        let reactions = if rejected {
            std::mem::take(&mut d.reject)
        } else {
            std::mem::take(&mut d.fulfill)
        };
        d.fulfill.clear();
        d.reject.clear();
        for reaction in reactions {
            self.enqueue(Job::Reaction {
                reaction,
                arg: v,
                rejected,
            });
        }
    }

    pub(crate) fn fulfill_promise(&mut self, p: ObjRef, v: Value) {
        self.settle(p, v, false);
    }

    pub(crate) fn reject_promise(&mut self, p: ObjRef, reason: Value) {
        self.settle(p, reason, true);
    }

    /// `PerformPromiseThen`.
    pub(crate) fn perform_then(
        &mut self,
        p: ObjRef,
        on_fulfilled: Handler,
        on_rejected: Handler,
        cap: Option<Capability>,
    ) {
        let fr = Reaction {
            cap,
            handler: on_fulfilled,
        };
        let rr = Reaction {
            cap,
            handler: on_rejected,
        };
        let Some(d) = self.promise_data(p) else {
            return;
        };
        d.handled = true;
        match d.state {
            PromiseState::Pending => {
                d.fulfill.push(fr);
                d.reject.push(rr);
                self.heap.charge(64);
            }
            PromiseState::Fulfilled => {
                let v = d.result;
                self.enqueue(Job::Reaction {
                    reaction: fr,
                    arg: v,
                    rejected: false,
                });
            }
            PromiseState::Rejected => {
                let v = d.result;
                self.enqueue(Job::Reaction {
                    reaction: rr,
                    arg: v,
                    rejected: true,
                });
            }
        }
    }

    /// `PromiseResolve(%Promise%, x)`.
    pub(crate) fn promise_resolve_intrinsic(&mut self, x: Value) -> JsResult<ObjRef> {
        if let Some(xo) = x.as_object() {
            if self.is_promise(x) {
                let ck = PropKey::Str(self.names.constructor);
                let c = self.get(xo, ck)?;
                if c == Value::object(self.intr.promise_ctor) {
                    return Ok(xo);
                }
            }
        }
        let p = self.new_promise();
        self.resolve_promise(p, x)?;
        Ok(p)
    }

    /// `PromiseResolve(C, x)`.
    pub(crate) fn promise_resolve(&mut self, c: Value, x: Value) -> JsResult<Value> {
        if let Some(xo) = x.as_object() {
            if self.is_promise(x) {
                let ck = PropKey::Str(self.names.constructor);
                let xc = self.get(xo, ck)?;
                if self.same_value(xc, c) {
                    return Ok(x);
                }
            }
        }
        let cap = self.new_promise_capability(c)?;
        self.call(cap.resolve, Value::UNDEFINED, &[x])?;
        Ok(cap.promise)
    }

    /// `NewPromiseCapability(C)`.
    pub(crate) fn new_promise_capability(&mut self, c: Value) -> JsResult<Capability> {
        if !self.is_constructor(c) {
            return Err(self.type_error("Promise capability constructor is not a constructor"));
        }
        if c == Value::object(self.intr.promise_ctor) {
            let p = self.new_promise();
            let (resolve, reject) = self.create_resolving_functions(p);
            return Ok(Capability {
                promise: Value::object(p),
                resolve,
                reject,
            });
        }
        let rec = self.new_record(vec![Value::UNDEFINED, Value::UNDEFINED]);
        let exec = self.native_with_data("", 2, capability_executor, Value::object(rec));
        let promise = self.construct(c, &[Value::object(exec)], None)?;
        let resolve = self.record_get(Value::object(rec), 0);
        let reject = self.record_get(Value::object(rec), 1);
        if !self.is_callable(resolve) || !self.is_callable(reject) {
            return Err(self.type_error("Promise resolve or reject function is not callable"));
        }
        Ok(Capability {
            promise,
            resolve,
            reject,
        })
    }

    /// `SpeciesConstructor(O, defaultConstructor)`.
    pub(crate) fn species_constructor(&mut self, o: ObjRef, default: Value) -> JsResult<Value> {
        let ck = PropKey::Str(self.names.constructor);
        let c = self.get(o, ck)?;
        if c.is_undefined() {
            return Ok(default);
        }
        let Some(co) = c.as_object() else {
            return Err(self.type_error("object.constructor is not an object"));
        };
        let sk = PropKey::Sym(self.names.sym_species);
        let s = self.get(co, sk)?;
        if s.is_nullish() {
            return Ok(default);
        }
        if self.is_constructor(s) {
            return Ok(s);
        }
        Err(self.type_error("object.constructor[Symbol.species] is not a constructor"))
    }

    /// `Invoke(V, P, args)`.
    pub(crate) fn invoke(&mut self, v: Value, name: &str, args: &[Value]) -> JsResult<Value> {
        let k = self.key(name);
        let f = self.get_v(v, k)?;
        self.call(f, v, args)
    }

    /// Run jobs until the queue is empty. Only terminations escape.
    pub(crate) fn run_jobs_inner(&mut self) -> JsResult<()> {
        let mut n = 0u64;
        while let Some(job) = self.jobs.pop_front() {
            n += 1;
            if n % 32 == 0 {
                self.check_native_tick()?;
            }
            let mark = self.scope_roots.len();
            if self.limits.gc_stress || self.heap.since_gc > self.gc_threshold {
                self.collect_with_job(job);
                if self.heap.bytes > self.limits.max_heap_bytes {
                    return Err(Abrupt::Terminate(
                        crate::vm::runtime::Termination::OutOfMemory,
                    ));
                }
            }
            let r = self.run_job(job);
            self.scope_roots.truncate(mark);
            match r {
                Ok(()) | Err(Abrupt::Throw(_)) => {}
                Err(t) => return Err(t),
            }
        }
        Ok(())
    }

    fn collect_with_job(&mut self, job: Job) {
        match job {
            Job::Reaction { reaction, arg, .. } => {
                self.scope_roots.push(arg);
                self.root_reaction(reaction);
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                self.scope_roots.push(Value::object(promise));
                self.scope_roots.push(thenable);
                self.scope_roots.push(then);
            }
            Job::Modules => {}
        }
        self.collect_garbage();
    }

    fn root_reaction(&mut self, r: Reaction) {
        if let Some(c) = r.cap {
            self.scope_roots.push(c.promise);
            self.scope_roots.push(c.resolve);
            self.scope_roots.push(c.reject);
        }
        match r.handler {
            Handler::Js(v) => self.scope_roots.push(v),
            Handler::Await(o) | Handler::AsyncGenReturn(o) => {
                self.scope_roots.push(Value::object(o));
            }
            Handler::Unwrap(_) => {}
        }
    }

    fn run_job(&mut self, job: Job) -> JsResult<()> {
        match job {
            Job::Reaction {
                reaction,
                arg,
                rejected,
            } => {
                self.scope_roots.push(arg);
                self.root_reaction(reaction);
                let result = match reaction.handler {
                    Handler::Js(f) => {
                        if f.is_undefined() {
                            if rejected {
                                Err(Abrupt::Throw(arg))
                            } else {
                                Ok(arg)
                            }
                        } else {
                            self.call(f, Value::UNDEFINED, &[arg])
                        }
                    }
                    Handler::Await(state) => return self.await_resume(state, rejected, arg),
                    Handler::AsyncGenReturn(g) => {
                        return self.async_gen_return_settled(g, rejected, arg);
                    }
                    Handler::Unwrap(done) => Ok(self.iter_result(arg, done)),
                };
                let Some(cap) = reaction.cap else {
                    return result.map(|_| ());
                };
                match result {
                    Ok(v) => self.call(cap.resolve, Value::UNDEFINED, &[v]).map(|_| ()),
                    Err(Abrupt::Throw(e)) => {
                        self.call(cap.reject, Value::UNDEFINED, &[e]).map(|_| ())
                    }
                    Err(t) => Err(t),
                }
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                self.scope_roots.push(Value::object(promise));
                self.scope_roots.push(thenable);
                self.scope_roots.push(then);
                let (res, rej) = self.create_resolving_functions(promise);
                match self.call(then, thenable, &[res, rej]) {
                    Err(Abrupt::Throw(e)) => self.call(rej, Value::UNDEFINED, &[e]).map(|_| ()),
                    other => other.map(|_| ()),
                }
            }
            Job::Modules => self.pump_modules(),
        }
    }
}

// ---- resolving functions ----

fn resolve_fn(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    if rt.record_get(rec, 1) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.record_set(rec, 1, Value::TRUE);
    let Some(p) = rt.record_get(rec, 0).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let v = rt.arg(ci, 0);
    rt.resolve_promise(p, v)?;
    Ok(Value::UNDEFINED)
}

fn reject_fn(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    if rt.record_get(rec, 1) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.record_set(rec, 1, Value::TRUE);
    if let Some(p) = rt.record_get(rec, 0).as_object() {
        let v = rt.arg(ci, 0);
        rt.reject_promise(p, v);
    }
    Ok(Value::UNDEFINED)
}

/// `GetCapabilitiesExecutor`.
fn capability_executor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    if !rt.record_get(rec, 0).is_undefined() || !rt.record_get(rec, 1).is_undefined() {
        return Err(rt.type_error("Promise executor has already been invoked"));
    }
    let a = rt.arg(ci, 0);
    let b = rt.arg(ci, 1);
    rt.record_set(rec, 0, a);
    rt.record_set(rec, 1, b);
    Ok(Value::UNDEFINED)
}

// ---- constructor and statics ----

fn promise_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Promise constructor cannot be invoked without 'new'"));
    }
    let executor = rt.arg(ci, 0);
    if !rt.is_callable(executor) {
        return Err(rt.type_error("Promise resolver is not a function"));
    }
    let fallback = rt.intr.promise_proto;
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let p = rt.new_promise_with_proto(proto);
    let (res, rej) = rt.create_resolving_functions(p);
    match rt.call(executor, Value::UNDEFINED, &[res, rej]) {
        Ok(_) => {}
        Err(Abrupt::Throw(e)) => {
            rt.call(rej, Value::UNDEFINED, &[e])?;
        }
        Err(t) => return Err(t),
    }
    Ok(Value::object(p))
}

fn promise_resolve_static(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !ci.this.is_object() {
        return Err(rt.type_error("Promise.resolve called on non-object"));
    }
    let x = rt.arg(ci, 0);
    rt.promise_resolve(ci.this, x)
}

fn promise_reject(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let cap = rt.new_promise_capability(ci.this)?;
    let r = rt.arg(ci, 0);
    rt.call(cap.reject, Value::UNDEFINED, &[r])?;
    Ok(cap.promise)
}

/// `IfAbruptRejectPromise`: a thrown error rejects the capability's promise.
fn reject_with(rt: &mut Runtime, cap: &Capability, r: JsResult<Value>) -> JsResult<Value> {
    match r {
        Err(Abrupt::Throw(e)) => {
            rt.call(cap.reject, Value::UNDEFINED, &[e])?;
            Ok(cap.promise)
        }
        other => other,
    }
}

/// Which combinator a `Promise.all`-style loop runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Combinator {
    All,
    AllSettled,
    Any,
    Race,
}

fn promise_any(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    combinator(rt, ci, Combinator::Any)
}

/// `Promise.any` reject element: collect the reason; reject once every element failed.
fn any_reject_element(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    if rt.record_get(rec, 0) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.record_set(rec, 0, Value::TRUE);
    let x = rt.arg(ci, 0);
    let index = rt.record_get(rec, 1).as_number().unwrap_or(0.0) as usize;
    let errors = rt.record_get(rec, 2);
    let reject = rt.record_get(rec, 3);
    let remaining = rt.record_get(rec, 4);
    rt.record_set(errors, index, x);
    if decrement(rt, remaining) {
        let items = rt.record_items(errors);
        let e = rt.new_aggregate_error(items, "All promises were rejected");
        rt.call(reject, Value::UNDEFINED, &[e])?;
    }
    Ok(Value::UNDEFINED)
}

fn promise_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    combinator(rt, ci, Combinator::All)
}

fn promise_all_settled(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    combinator(rt, ci, Combinator::AllSettled)
}

fn promise_race(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    combinator(rt, ci, Combinator::Race)
}

fn combinator(rt: &mut Runtime, ci: &CallInfo, which: Combinator) -> JsResult<Value> {
    let c = ci.this;
    let cap = rt.new_promise_capability(c)?;
    // GetPromiseResolve.
    let resolve = match c.as_object() {
        Some(co) => {
            let rk = rt.key("resolve");
            rt.get(co, rk)
        }
        None => Err(rt.type_error("Promise combinator called on non-object")),
    };
    let resolve = match resolve {
        Ok(f) if rt.is_callable(f) => f,
        Ok(_) => {
            let e = rt.type_error("Promise resolve is not a function");
            return reject_with(rt, &cap, Err(e));
        }
        Err(e) => return reject_with(rt, &cap, Err(e)),
    };
    let iterable = rt.arg(ci, 0);
    let (it, next) = match rt.get_iterator(iterable) {
        Ok(x) => x,
        Err(e) => return reject_with(rt, &cap, Err(e)),
    };
    let mut done = false;
    let r = combinator_loop(rt, which, c, &cap, resolve, it, next, &mut done);
    match r {
        Err(Abrupt::Throw(e)) => {
            if !done {
                rt.iterator_close_quiet(it)?;
            }
            rt.call(cap.reject, Value::UNDEFINED, &[e])?;
            Ok(cap.promise)
        }
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
fn combinator_loop(
    rt: &mut Runtime,
    which: Combinator,
    c: Value,
    cap: &Capability,
    resolve: Value,
    it: Value,
    next: Value,
    done: &mut bool,
) -> JsResult<Value> {
    let values = Value::object(rt.new_record(Vec::new()));
    let remaining = Value::object(rt.new_record(vec![Value::number(1.0)]));
    let mut index = 0u32;
    loop {
        rt.check_native_tick()?;
        let step = match rt.iterator_step(it, next) {
            Ok(s) => s,
            Err(e) => {
                *done = true;
                return Err(e);
            }
        };
        let Some(next_value) = step else {
            *done = true;
            if which != Combinator::Race && decrement(rt, remaining) {
                let items = rt.record_items(values);
                if which == Combinator::Any {
                    let e = rt.new_aggregate_error(items, "All promises were rejected");
                    rt.call(cap.reject, Value::UNDEFINED, &[e])?;
                } else {
                    let arr = rt.new_array(items);
                    rt.call(cap.resolve, Value::UNDEFINED, &[Value::object(arr)])?;
                }
            }
            return Ok(cap.promise);
        };
        let next_promise = rt.call(resolve, c, &[next_value])?;
        if which == Combinator::Race {
            rt.invoke(next_promise, "then", &[cap.resolve, cap.reject])?;
            continue;
        }
        rt.record_push(values, Value::UNDEFINED);
        let idx = Value::number(index as f64);
        let (on_ful, on_rej) = if which == Combinator::Any {
            let rec = rt.new_record(vec![Value::FALSE, idx, values, cap.reject, remaining]);
            let g = rt.native_with_data("", 1, any_reject_element, Value::object(rec));
            (cap.resolve, Value::object(g))
        } else if which == Combinator::All {
            let rec = rt.new_record(vec![Value::FALSE, idx, values, cap.resolve, remaining]);
            let f = rt.native_with_data("", 1, all_resolve_element, Value::object(rec));
            (Value::object(f), cap.reject)
        } else {
            let called = Value::object(rt.new_record(vec![Value::FALSE]));
            let rec = rt.new_record(vec![called, idx, values, cap.resolve, remaining]);
            let f = rt.native_with_data("", 1, settled_fulfilled_element, Value::object(rec));
            let g = rt.native_with_data("", 1, settled_rejected_element, Value::object(rec));
            (Value::object(f), Value::object(g))
        };
        let n = rt.record_get(remaining, 0).as_number().unwrap_or(0.0);
        rt.record_set(remaining, 0, Value::number(n + 1.0));
        rt.invoke(next_promise, "then", &[on_ful, on_rej])?;
        index = index.saturating_add(1);
    }
}

/// Decrement the remaining-elements counter; `true` when it reaches zero.
fn decrement(rt: &mut Runtime, remaining: Value) -> bool {
    let n = rt.record_get(remaining, 0).as_number().unwrap_or(1.0) - 1.0;
    rt.record_set(remaining, 0, Value::number(n));
    n == 0.0
}

/// Store `v` at the element's index; resolve with the array once every element is in.
fn element_done(rt: &mut Runtime, rec: Value, v: Value) -> JsResult<Value> {
    let index = rt.record_get(rec, 1).as_number().unwrap_or(0.0) as usize;
    let values = rt.record_get(rec, 2);
    let resolve = rt.record_get(rec, 3);
    let remaining = rt.record_get(rec, 4);
    rt.record_set(values, index, v);
    if decrement(rt, remaining) {
        let items = rt.record_items(values);
        let arr = rt.new_array(items);
        rt.call(resolve, Value::UNDEFINED, &[Value::object(arr)])?;
    }
    Ok(Value::UNDEFINED)
}

fn all_resolve_element(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    if rt.record_get(rec, 0) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.record_set(rec, 0, Value::TRUE);
    let x = rt.arg(ci, 0);
    element_done(rt, rec, x)
}

fn settled_element(rt: &mut Runtime, ci: &CallInfo, rejected: bool) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    let called = rt.record_get(rec, 0);
    if rt.record_get(called, 0) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    rt.record_set(called, 0, Value::TRUE);
    let x = rt.arg(ci, 0);
    let o = rt.new_object();
    let (status, key) = if rejected {
        ("rejected", "reason")
    } else {
        ("fulfilled", "value")
    };
    let s = rt.new_str(status);
    let sk = rt.key("status");
    rt.put(o, sk, s, WEC);
    let k = rt.key(key);
    rt.put(o, k, x, WEC);
    element_done(rt, rec, Value::object(o))
}

fn settled_fulfilled_element(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    settled_element(rt, ci, false)
}

fn settled_rejected_element(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    settled_element(rt, ci, true)
}

// ---- prototype ----

fn this_promise(rt: &mut Runtime, ci: &CallInfo, method: &str) -> JsResult<ObjRef> {
    match ci.this.as_object() {
        Some(o) if rt.is_promise(ci.this) => Ok(o),
        _ => Err(rt.type_error(&format!(
            "Method Promise.prototype.{method} called on incompatible receiver"
        ))),
    }
}

fn promise_then(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let p = this_promise(rt, ci, "then")?;
    let pc = Value::object(rt.intr.promise_ctor);
    let c = rt.species_constructor(p, pc)?;
    let cap = rt.new_promise_capability(c)?;
    let f = rt.arg(ci, 0);
    let r = rt.arg(ci, 1);
    let f = if rt.is_callable(f) {
        f
    } else {
        Value::UNDEFINED
    };
    let r = if rt.is_callable(r) {
        r
    } else {
        Value::UNDEFINED
    };
    rt.perform_then(p, Handler::Js(f), Handler::Js(r), Some(cap));
    Ok(cap.promise)
}

fn promise_catch(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let r = rt.arg(ci, 0);
    rt.invoke(ci.this, "then", &[Value::UNDEFINED, r])
}

fn promise_finally(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(p) = ci.this.as_object() else {
        return Err(rt.type_error("Promise.prototype.finally called on non-object"));
    };
    let pc = Value::object(rt.intr.promise_ctor);
    let c = rt.species_constructor(p, pc)?;
    let on_finally = rt.arg(ci, 0);
    let (then_f, catch_f) = if rt.is_callable(on_finally) {
        let rec = Value::object(rt.new_record(vec![on_finally, c]));
        let t = rt.native_with_data("", 1, then_finally, rec);
        let k = rt.native_with_data("", 1, catch_finally, rec);
        (Value::object(t), Value::object(k))
    } else {
        (on_finally, on_finally)
    };
    rt.invoke(ci.this, "then", &[then_f, catch_f])
}

fn finally_common(rt: &mut Runtime, ci: &CallInfo, f: NativeFn) -> JsResult<Value> {
    let rec = rt.native_data(ci.callee);
    let on_finally = rt.record_get(rec, 0);
    let c = rt.record_get(rec, 1);
    let result = rt.call(on_finally, Value::UNDEFINED, &[])?;
    let promise = rt.promise_resolve(c, result)?;
    let v = rt.arg(ci, 0);
    let thunk = rt.native_with_data("", 0, f, v);
    rt.invoke(promise, "then", &[Value::object(thunk)])
}

fn then_finally(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    finally_common(rt, ci, value_thunk)
}

fn catch_finally(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    finally_common(rt, ci, thrower)
}

fn value_thunk(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(rt.native_data(ci.callee))
}

fn thrower(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Err(Abrupt::Throw(rt.native_data(ci.callee)))
}
