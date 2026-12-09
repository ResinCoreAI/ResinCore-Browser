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
mod w3;
mod w4;

use resincore_dom::{Document, NodeId};
use resincore_script::vm::{EvalError, Runtime, RuntimeLimits, Value};

pub use generated::InterfaceId;
pub use hooks::{
    ConsoleLevel, CssRect, ElementGeometry, FetchCredentials, FetchMode, FetchRequest,
    FetchResponse, HostHooks, ModuleLoadError, ModuleRequest, NullHooks, StorageChange, TaskId,
    TaskSource, TimerId, ViewportInfo,
};
pub use state::{ControlState, DocumentInfo, NavigatorInfo, WebState};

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

/// Modifier keys held during a UI event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt / Option.
    pub alt: bool,
    /// Meta (Windows / Command).
    pub meta: bool,
}

/// A trusted UI event the host fires at a node ([`WebRealm::fire_ui_event`]). Bubbling and
/// cancelability follow the event type (UI Events §4).
#[derive(Clone, Copy, Debug)]
pub enum UiEvent<'a> {
    /// `click`, `mousedown`, `mouseover`, `pointerdown`, … (a `pointer*` type makes a
    /// `PointerEvent`). Coordinates are viewport CSS px.
    Mouse {
        /// Event type.
        type_: &'a str,
        /// `clientX`.
        x: f64,
        /// `clientY`.
        y: f64,
        /// `button` (0 primary, 1 middle, 2 secondary).
        button: i32,
        /// `buttons` (bit 0 primary, 1 secondary, 2 middle).
        buttons: u16,
        /// Modifiers.
        mods: Modifiers,
        /// `detail` (the click count).
        detail: i32,
        /// `relatedTarget`.
        related: Option<NodeId>,
    },
    /// `wheel`.
    Wheel {
        /// `clientX`.
        x: f64,
        /// `clientY`.
        y: f64,
        /// `deltaX`.
        delta_x: f64,
        /// `deltaY`.
        delta_y: f64,
        /// `deltaMode` (0 pixels, 1 lines).
        delta_mode: u32,
        /// Modifiers.
        mods: Modifiers,
    },
    /// `keydown`, `keyup`, `keypress`.
    Key {
        /// Event type.
        type_: &'a str,
        /// `key`.
        key: &'a str,
        /// `code`.
        code: &'a str,
        /// `location`.
        location: u32,
        /// Modifiers.
        mods: Modifiers,
        /// `repeat`.
        repeat: bool,
        /// `keyCode` (legacy).
        key_code: u32,
        /// `charCode` (legacy, `keypress` only).
        char_code: u32,
    },
    /// `focus`, `blur`, `focusin`, `focusout`.
    Focus {
        /// Event type.
        type_: &'a str,
        /// `relatedTarget`.
        related: Option<NodeId>,
    },
    /// `beforeinput`, `input`.
    Input {
        /// Event type.
        type_: &'a str,
        /// `data`.
        data: Option<&'a str>,
        /// `inputType`.
        input_type: &'a str,
    },
    /// A plain `Event` (`change`, `submit`, `reset`, …).
    Plain {
        /// Event type.
        type_: &'a str,
    },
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
        if let Err(e) = w3::install(&mut rt) {
            return Err(rt.describe(e));
        }
        if let Err(e) = w4::install(&mut rt) {
            return Err(rt.describe(e));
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

    /// Fire trusted UI event `ev` at `target`; `false` if a listener canceled it. Only a
    /// termination is returned as an error.
    pub fn fire_ui_event(&mut self, target: NodeId, ev: &UiEvent<'_>) -> Result<bool, EvalError> {
        let r = impls::html_element::fire(&mut self.rt, target, ev);
        self.finish(r)
    }

    /// Mark script element `node` as prepared ("already started"): the parser's scripts,
    /// so that moving them never runs them again.
    pub fn mark_script_started(&mut self, node: NodeId) {
        if let Some(s) = self.state_mut() {
            s.started_scripts.insert(node);
        }
    }

    /// Set `document.currentScript` (around each script the host runs).
    pub fn set_current_script(&mut self, node: Option<NodeId>) {
        if let Some(s) = self.state_mut() {
            s.current_script = node;
        }
    }

    /// The external script elements script inserted since the last call, in order: the host
    /// fetches and runs each (with [`WebRealm::set_current_script`]), then fires `load` or
    /// `error` at it.
    pub fn take_inserted_scripts(&mut self) -> Vec<NodeId> {
        self.state_mut()
            .map(|s| std::mem::take(&mut s.inserted_scripts))
            .unwrap_or_default()
    }

    /// The user changed the value of control `node` (the host, before firing `input`).
    pub fn set_control_value(&mut self, node: NodeId, value: &str) {
        if let Some(s) = self.state_mut() {
            s.controls.entry(node).or_default().value = Some(value.to_owned());
        }
    }

    /// The user changed the checkedness of checkbox or radio `node` (checking a radio
    /// unchecks the rest of its group).
    pub fn set_control_checked(&mut self, node: NodeId, checked: bool) {
        let before = self.state().map_or(0, |s| s.dirty_controls.len());
        let r = impls::forms::set_checkedness(&mut self.rt, node, checked);
        // The host made this change: nothing to hand back to it.
        if let Some(s) = self.state_mut() {
            s.dirty_controls.truncate(before);
        }
        let _ = self.finish(r);
    }

    /// The controls whose state script changed since the last call, with their state
    /// (`None`: back to the defaults, after `form.reset()`).
    pub fn take_control_changes(&mut self) -> Vec<(NodeId, Option<ControlState>)> {
        let Some(s) = self.state_mut() else {
            return Vec::new();
        };
        let dirty = std::mem::take(&mut s.dirty_controls);
        dirty
            .into_iter()
            .map(|n| (n, s.controls.get(&n).cloned()))
            .collect()
    }

    /// The focus moved by the user's action (or the page's): update `activeElement` and fire
    /// `blur`/`focusout` and `focus`/`focusin`.
    pub fn set_focus(&mut self, node: Option<NodeId>) -> Result<(), EvalError> {
        let r = impls::html_element::move_focus(&mut self.rt, node);
        self.finish(r)
    }

    /// The focused element as the realm knows it.
    pub fn focus(&self) -> Option<NodeId> {
        self.state().and_then(|s| s.focus)
    }

    /// A focus change script asked for (`focus()`/`blur()`) since the last call.
    pub fn take_focus_request(&mut self) -> Option<Option<NodeId>> {
        self.state_mut().and_then(|s| s.focus_request.take())
    }

    /// Elements whose activation behaviour script triggered since the last call (`click()`
    /// on a link or a submit button, `form.submit()`).
    pub fn take_activations(&mut self) -> Vec<NodeId> {
        self.state_mut()
            .map(|s| std::mem::take(&mut s.activations))
            .unwrap_or_default()
    }

    /// The host's answer to `fetch` request `id` ([`HostHooks::fetch`]). A body past the
    /// realm's limit fails the request instead.
    pub fn deliver_fetch(&mut self, id: u32, response: FetchResponse) -> Result<(), EvalError> {
        let FetchResponse { body, .. } = &response;
        let stored = self.state_mut().and_then(|s| s.w3.add_body(body.clone()));
        let Some(body_id) = stored else {
            return self.fail_fetch(id);
        };
        let head = FetchResponse {
            body: Vec::new(),
            ..response
        };
        let args = w3::response_args(&mut self.rt, id, &head, body_id);
        let r = w3::dispatch(&mut self.rt, &args);
        self.finish(r)
    }

    /// Request `id` failed (network error, CORS, refused).
    pub fn fail_fetch(&mut self, id: u32) -> Result<(), EvalError> {
        let r = w3::dispatch(
            &mut self.rt,
            &[Value::number(f64::from(id)), Value::bool(false)],
        );
        self.finish(r)
    }

    /// `history.length` of the document's session history when it loaded.
    pub fn set_history_length(&mut self, n: u32) {
        if let Some(s) = self.state_mut() {
            s.w3.history_length = n;
        }
    }

    /// The document's Content Security Policy: without `'unsafe-eval'`, `eval` and the
    /// `Function` constructors throw an `EvalError`; inline scripts that script inserts run
    /// only if it allows them.
    pub fn set_csp(&mut self, csp: resincore_url::csp::PolicySet) {
        if let Some(s) = self.state_mut() {
            s.allow_eval = csp.allows_eval();
            s.csp = csp;
        }
    }

    /// Set `document.visibilityState`.
    pub fn set_visible(&mut self, visible: bool) {
        if let Some(s) = self.state_mut() {
            s.visible = visible;
        }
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

    /// Run `src` as module `url` (`<script type=module>`; an inline one gets a key of its
    /// own under the document's URL). Imports are resolved against `url` and loaded through
    /// [`HostHooks::load_module`]; the module evaluates once its graph arrived, here or in a
    /// later [`WebRealm::provide_module`]. Returns the first error of a graph that finished.
    pub fn eval_module(&mut self, url: &str, src: &str) -> Result<(), EvalError> {
        self.rt.eval_module(url, src)
    }

    /// Deliver the source of module `url` (or why it failed to load) that
    /// [`HostHooks::load_module`] asked for.
    pub fn provide_module(
        &mut self,
        url: &str,
        source: Result<&str, &str>,
    ) -> Result<(), EvalError> {
        self.rt.provide_module(url, source)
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

    /// Run posted-message task `task` (`MessageChannel`, `postMessage`; queued through
    /// [`HostHooks::queue_task`]). Does not perform the microtask checkpoint.
    pub fn run_task(&mut self, task: TaskId) -> Result<(), EvalError> {
        if let Some(s) = self.state_mut() {
            w4::task_ran(s);
        }
        let r = w4::dispatch(
            &mut self.rt,
            &[Value::number(0.0), Value::number(task.0 as f64)],
        );
        self.finish(r)
    }

    /// The microtask checkpoint (HTML §8.1.7.3): run promise jobs, then deliver pending
    /// `MutationObserver` records and run the jobs that queued, until nothing is left (at
    /// most [`w4::MAX_DELIVERY_ROUNDS`] rounds). The first error is returned; a termination
    /// stops at once.
    pub fn checkpoint(&mut self) -> Result<(), EvalError> {
        let mut first = self.rt.run_jobs();
        if matches!(first, Err(EvalError::Terminated(_))) {
            return first;
        }
        for _ in 0..w4::MAX_DELIVERY_ROUNDS {
            if !self.state().is_some_and(w4::has_mutations) {
                break;
            }
            let r = w4::dispatch(&mut self.rt, &[Value::number(1.0)]);
            let r = self.finish(r);
            let terminated = matches!(r, Err(EvalError::Terminated(_)));
            if first.is_ok() {
                first = r;
            }
            if terminated {
                return first;
            }
            let r = self.rt.run_jobs();
            let terminated = matches!(r, Err(EvalError::Terminated(_)));
            if first.is_ok() {
                first = r;
            }
            if terminated {
                return first;
            }
        }
        first
    }

    /// The rendering update's script steps (HTML §8.1.7.3 "update the rendering", after the
    /// animation-frame callbacks): `resize` and `scroll` events, `MediaQueryList` changes,
    /// `ResizeObserver` and `IntersectionObserver` callbacks. The host calls it after
    /// script ran or the viewport changed, with its layout available to
    /// [`HostHooks::element_geometry`]. Does not perform the microtask checkpoint.
    pub fn update_rendering(&mut self) -> Result<(), EvalError> {
        let r = w4::dispatch(&mut self.rt, &[Value::number(2.0)]);
        self.finish(r)
    }

    fn finish<T>(&mut self, r: Result<T, resincore_script::vm::Exception>) -> Result<T, EvalError> {
        let r = r.map_err(|e| self.rt.describe(e));
        self.rt.release_temporaries();
        r
    }
}
