//! Web API bindings for ResinCoreScript (phase-4 design §2, §7.4, §12).
//!
//! This crate is the one place that knows both the engine's [`Value`] and the DOM's
//! [`NodeId`]. A [`WebRealm`] is a [`Runtime`] whose global object is a `Window`, backed by
//! a [`Document`] and by the embedder's [`HostHooks`].
//!
//! - **Generated bindings** (`src/generated/`, from `idl/*.webidl` by
//!   `cargo xtask gen webidl`): interface objects, prototypes, attribute accessors and
//!   operations with WebIDL argument conversion and `this` checks. They call the
//!   hand-written `src/impls/*`.
//! - **Wrappers**: a node's JavaScript object is created when script first touches the
//!   node and is cached in the engine's weak wrapper table, so `document.body ===
//!   document.body`. Wrappers of connected nodes are retained; the wrappers of a detached
//!   subtree live and die together, so DOM ↔ JS cycles are collectable (design §7.4).
//! - **[`HostHooks`]**: time, console, timers, animation frames, task queueing and module
//!   loading come from the embedder (the renderer, WP-W1). The realm has no clock or event
//!   loop of its own.

#![forbid(unsafe_code)]

mod binding;
#[rustfmt::skip]
mod generated;
mod hooks;
mod impls;
mod state;

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{EvalError, Runtime, RuntimeLimits, Value};

pub use generated::InterfaceId;
pub use hooks::{
    ConsoleLevel, HostHooks, ModuleLoadError, ModuleRequest, NullHooks, TaskId, TaskSource, TimerId,
};
pub use state::{DocumentInfo, NavigatorInfo, WebState};

/// `document.readyState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReadyState {
    /// The parser is running.
    Loading,
    /// Parsing finished; subresources are loading.
    Interactive,
    /// Everything loaded.
    Complete,
}

impl ReadyState {
    /// The string scripts see.
    pub fn as_str(self) -> &'static str {
        match self {
            ReadyState::Loading => "loading",
            ReadyState::Interactive => "interactive",
            ReadyState::Complete => "complete",
        }
    }
}

/// Where [`WebRealm::fire_event`] dispatches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventTarget {
    /// The window (`load`, `resize`, …).
    Window,
    /// The document node.
    Document,
    /// A node of the document.
    Node(NodeId),
}

/// A JavaScript realm for one document.
pub struct WebRealm {
    rt: Runtime,
}

impl WebRealm {
    /// A realm for `document` with the Web API bindings installed. `document` moves into
    /// the realm (reach it with [`WebRealm::document`]).
    pub fn new(
        document: Document,
        hooks: Box<dyn HostHooks>,
        limits: RuntimeLimits,
    ) -> Result<WebRealm, EvalError> {
        let mut rt = Runtime::new(limits);
        rt.set_host_state(Box::new(WebState::new(document, hooks)));
        let protos = match binding::install(&mut rt) {
            Ok(p) => p,
            Err(e) => return Err(rt.describe(e)),
        };
        for p in protos.iter().flatten() {
            if rt.add_root(Value::object(*p)).is_none() {
                let e = rt.throw_range_error("too many roots");
                return Err(rt.describe(e));
            }
        }
        if let Some(s) = rt.host_state_mut::<WebState>() {
            s.set_protos(protos);
        }
        rt.release_temporaries();
        Ok(WebRealm { rt })
    }

    /// The engine.
    pub fn runtime(&mut self) -> &mut Runtime {
        &mut self.rt
    }

    fn state(&self) -> Option<&WebState> {
        self.rt.host_state::<WebState>()
    }

    fn state_mut(&mut self) -> Option<&mut WebState> {
        self.rt.host_state_mut::<WebState>()
    }

    /// The document.
    pub fn document(&self) -> Option<&Document> {
        self.state().map(|s| &s.document)
    }

    /// The document, for the host's own mutations (the parser, WP-W1).
    pub fn document_mut(&mut self) -> Option<&mut Document> {
        self.state_mut().map(|s| &mut s.document)
    }

    /// The hooks.
    pub fn hooks_mut(&mut self) -> Option<&mut (dyn HostHooks + 'static)> {
        self.state_mut().map(|s| &mut *s.hooks)
    }

    /// Set `document.readyState`.
    pub fn set_ready_state(&mut self, state: ReadyState) {
        if let Some(s) = self.state_mut() {
            s.ready_state = state;
        }
    }

    /// Swap the realm's document with `other` (the host takes the document out to lay it
    /// out, and puts it back before running script).
    pub fn swap_document(&mut self, other: &mut Document) {
        if let Some(s) = self.state_mut() {
            std::mem::swap(&mut s.document, other);
        }
    }

    /// Set the document's URL, encoding and content type.
    pub fn set_document_info(&mut self, info: DocumentInfo) {
        if let Some(s) = self.state_mut() {
            s.info = info;
        }
    }

    /// Set what `navigator` reports.
    pub fn set_navigator(&mut self, info: NavigatorInfo) {
        if let Some(s) = self.state_mut() {
            s.navigator = info;
        }
    }

    /// Fire a trusted event named `type_` at `target` (HTML "fire an event"): listeners run,
    /// and an exception a listener throws is reported to the console. Returns `false` if a
    /// listener canceled the event. Only a termination is returned as an error.
    pub fn fire_event(
        &mut self,
        target: EventTarget,
        type_: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> Result<bool, EvalError> {
        let r = self.fire_event_inner(target, type_, bubbles, cancelable);
        self.finish(r)
    }

    fn fire_event_inner(
        &mut self,
        target: EventTarget,
        type_: &str,
        bubbles: bool,
        cancelable: bool,
    ) -> Result<bool, resincore_script::vm::Exception> {
        let rt = &mut self.rt;
        let t = match target {
            EventTarget::Window => impls::event_target::Target::Window,
            EventTarget::Document | EventTarget::Node(_) => {
                let node = match target {
                    EventTarget::Node(n) => n,
                    _ => match rt.host_state::<WebState>() {
                        Some(s) => s.document.root(),
                        None => return Ok(true),
                    },
                };
                let w = binding::wrap_node(rt, node)?;
                match w.as_object() {
                    Some(o) => impls::event_target::Target::Object(o),
                    None => return Ok(true),
                }
            }
        };
        let ev = impls::event::new_trusted(rt, type_, bubbles, cancelable)?;
        impls::event_target::dispatch(rt, t, ev)
    }

    /// Report an uncaught exception of a script the host ran (HTML "report the
    /// exception"): an `Uncaught …` console error.
    pub fn report_error(&mut self, e: &EvalError) {
        let msg = match e {
            EvalError::Thrown { message, .. } => format!("Uncaught {message}"),
            EvalError::Syntax(s) => format!("Uncaught SyntaxError: {s}"),
            EvalError::Terminated(t) => format!("Script terminated: {t:?}"),
        };
        if let Some(s) = self.state_mut() {
            s.hooks.console(ConsoleLevel::Error, &msg);
        }
    }

    /// Run `src` as a classic script (followed by a microtask checkpoint).
    pub fn eval(&mut self, src: &str) -> Result<Value, EvalError> {
        self.rt.eval_script(src)
    }

    /// The wrapper of `node` (created if needed), e.g. for `event.target`.
    pub fn wrap_node(&mut self, node: NodeId) -> Result<Value, EvalError> {
        let r = binding::wrap_node(&mut self.rt, node);
        self.finish(r)
    }

    /// Run timer `id` (the host's timer task). A one-shot timer is forgotten afterwards; an
    /// interval stays until cleared. Does not perform the microtask checkpoint (the event
    /// loop does, [`Runtime::run_jobs`]).
    pub fn fire_timer(&mut self, id: TimerId) -> Result<(), EvalError> {
        let Some((callback, args, repeat)) = self.state().and_then(|s| {
            let t = s.timers.get(&id.0)?;
            Some((t.callback, t.args.clone(), t.repeat))
        }) else {
            return Ok(());
        };
        let f = self.rt.root_value(callback);
        let args: Vec<Value> = args.iter().map(|&r| self.rt.root_value(r)).collect();
        let global = Value::object(self.rt.global_object());
        let r = self.rt.call_function(f, global, &args).map(|_| ());
        if !repeat {
            if let Err(e) = impls::timers::stop(&mut self.rt, id.0) {
                return Err(self.rt.describe(e));
            }
        }
        self.finish(r)
    }

    /// Run the animation-frame callbacks registered before this call with `now_ms` (the
    /// frame time from the host's animation clock). Callbacks registered meanwhile wait for
    /// the next frame. Every callback runs even if one throws; the first exception is
    /// returned. A termination stops at once.
    pub fn run_animation_frame_callbacks(&mut self, now_ms: f64) -> Result<(), EvalError> {
        let frames = match self.state_mut() {
            Some(s) => std::mem::take(&mut s.frames),
            None => return Ok(()),
        };
        let mut first = Ok(());
        let mut rest = frames.into_iter();
        for (_, root) in rest.by_ref() {
            let f = self.rt.root_value(root);
            let r = self
                .rt
                .call_function(f, Value::UNDEFINED, &[Value::number(now_ms)]);
            self.rt.remove_root(root);
            if let Err(e) = r {
                let terminated = e.thrown().is_none();
                if first.is_ok() {
                    first = Err(e);
                }
                if terminated {
                    break;
                }
            }
        }
        for (_, root) in rest {
            self.rt.remove_root(root);
        }
        self.rt.release_temporaries();
        first.map_err(|e| self.rt.describe(e))
    }

    fn finish<T>(&mut self, r: Result<T, resincore_script::vm::Exception>) -> Result<T, EvalError> {
        let r = r.map_err(|e| self.rt.describe(e));
        self.rt.release_temporaries();
        r
    }
}
