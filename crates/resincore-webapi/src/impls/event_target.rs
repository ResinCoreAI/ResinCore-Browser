//! `EventTarget` (DOM §2.7–§2.10): listener lists and event dispatch.
//!
//! A target's listeners are a chain of internal host objects (callback, type, flags, next)
//! hanging from a slot of the target's wrapper; the window's chain hangs from a persistent
//! root. Everything a listener holds is therefore traced by the collector and dies with its
//! target's wrapper (design §7.4): a node in the document keeps its wrapper, a detached
//! subtree keeps it while script can reach it, and only script can dispatch to it then.
//!
//! Dispatch follows the DOM algorithm without shadow trees: the path is the target, its
//! ancestors, the document and (except for `load`) the window; capture listeners run from
//! the window down to the target, then the others from the target up (all the way only when
//! the event bubbles). A listener that throws is reported to the console and dispatch goes
//! on; a termination ends it. After the listeners of a target in the bubbling pass, an
//! `on<type>` property holding a function is called too (event handler IDL attributes, which
//! WP-W2 turns into proper attributes).

use resincore_dom::NodeId;
use resincore_script::vm::{EvalError, Exception, ObjRef, Runtime, Value};

use super::event;
use super::with_state;
use crate::binding::wrap_node;
use crate::generated::InterfaceId;
use crate::hooks::ConsoleLevel;
use crate::state::{WebState, node_from_host_id};

/// Tag of listener objects (not an interface: scripts never see them).
const LISTENER_TAG: u32 = 0xFFFF_0001;
/// Host slot of a target's wrapper that holds its first listener.
pub(crate) const LISTENERS_SLOT: usize = 16;

// Slots of a listener object.
const CALLBACK: usize = 0;
const TYPE: usize = 1;
const FLAGS: usize = 2;
const NEXT: usize = 3;

const CAPTURE: u32 = 1;
const ONCE: u32 = 2;
const PASSIVE: u32 = 4;
const REMOVED: u32 = 8;

/// Most listeners per target and type looked at in one dispatch, and most per target.
const MAX_LISTENERS: usize = 10_000;
/// Longest event path (deeper nodes are cut off at the top).
const MAX_PATH: usize = 4_096;

/// An event target as dispatch sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    /// The window (the global object).
    Window,
    /// A wrapper or another platform object.
    Object(ObjRef),
}

impl Target {
    fn of(rt: &Runtime, this: ObjRef) -> Target {
        if this == rt.global_object() {
            Target::Window
        } else {
            Target::Object(this)
        }
    }

    fn value(self, rt: &Runtime) -> Value {
        match self {
            Target::Window => Value::object(rt.global_object()),
            Target::Object(o) => Value::object(o),
        }
    }
}

fn head(rt: &mut Runtime, t: Target) -> Result<Value, Exception> {
    Ok(match t {
        Target::Window => match with_state(rt, |s| s.window_listeners)? {
            Some(r) => rt.root_value(r),
            None => Value::UNDEFINED,
        },
        Target::Object(o) => rt.host_slot(o, LISTENERS_SLOT),
    })
}

fn set_head(rt: &mut Runtime, t: Target, v: Value) -> Result<(), Exception> {
    match t {
        Target::Window => {
            if let Some(old) = with_state(rt, |s| s.window_listeners.take())? {
                rt.remove_root(old);
            }
            if !v.is_undefined() {
                let Some(r) = rt.add_root(v) else {
                    return Err(rt.throw_range_error("too many listeners"));
                };
                with_state(rt, |s| s.window_listeners = Some(r))?;
            }
        }
        Target::Object(o) => {
            if !rt.set_host_slot(o, LISTENERS_SLOT, v) {
                return Err(rt.throw_type_error("this object cannot hold listeners"));
            }
        }
    }
    Ok(())
}

fn flags(rt: &Runtime, l: ObjRef) -> u32 {
    rt.host_slot(l, FLAGS).as_number().unwrap_or(0.0) as u32
}

/// The listeners of `t` in order (at most [`MAX_LISTENERS`]).
fn listeners(rt: &mut Runtime, t: Target) -> Result<Vec<ObjRef>, Exception> {
    let mut out = Vec::new();
    let mut cur = head(rt, t)?.as_object();
    while let Some(l) = cur {
        if out.len() >= MAX_LISTENERS {
            break;
        }
        out.push(l);
        cur = rt.host_slot(l, NEXT).as_object();
    }
    Ok(out)
}

/// `capture`, `once` and `passive` from the options argument ("flatten more").
fn options(rt: &mut Runtime, v: Value) -> Result<(bool, bool, bool), Exception> {
    let Some(o) = v.as_object() else {
        return Ok((rt.convert_to_boolean(v), false, false));
    };
    let capture = rt.get_property(o, "capture")?;
    let once = rt.get_property(o, "once")?;
    let passive = rt.get_property(o, "passive")?;
    Ok((
        rt.convert_to_boolean(capture),
        rt.convert_to_boolean(once),
        rt.convert_to_boolean(passive),
    ))
}

/// The listener of `t` for (`type`, `callback`, `capture`) that is not removed.
fn find(
    rt: &mut Runtime,
    t: Target,
    type_: &str,
    callback: Value,
    capture: bool,
) -> Result<Option<ObjRef>, Exception> {
    for l in listeners(rt, t)? {
        let f = flags(rt, l);
        if f & REMOVED != 0 || (f & CAPTURE != 0) != capture {
            continue;
        }
        if rt.host_slot(l, CALLBACK) != callback {
            continue;
        }
        let ty = rt.host_slot(l, TYPE);
        if rt.string_contents(ty).as_deref() == Some(type_) {
            return Ok(Some(l));
        }
    }
    Ok(None)
}

/// Mark `l` removed and take it out of `t`'s chain.
fn unlink(rt: &mut Runtime, t: Target, l: ObjRef) -> Result<(), Exception> {
    let f = flags(rt, l) | REMOVED;
    rt.set_host_slot(l, FLAGS, Value::number(f64::from(f)));
    let next = rt.host_slot(l, NEXT);
    let mut prev: Option<ObjRef> = None;
    let mut cur = head(rt, t)?.as_object();
    let mut steps = 0;
    while let Some(c) = cur {
        steps += 1;
        if steps > MAX_LISTENERS * 2 {
            break;
        }
        if c == l {
            match prev {
                None => set_head(rt, t, next)?,
                Some(p) => {
                    rt.set_host_slot(p, NEXT, next);
                }
            }
            break;
        }
        prev = Some(c);
        cur = rt.host_slot(c, NEXT).as_object();
    }
    Ok(())
}

pub(crate) fn add_event_listener(
    rt: &mut Runtime,
    this: ObjRef,
    type_: String,
    callback: Option<Value>,
    options_v: Value,
) -> Result<(), Exception> {
    let (capture, once, passive) = options(rt, options_v)?;
    let Some(callback) = callback.filter(|v| !v.is_nullish()) else {
        return Ok(());
    };
    let t = Target::of(rt, this);
    if find(rt, t, &type_, callback, capture)?.is_some() {
        return Ok(());
    }
    let existing = listeners(rt, t)?;
    if existing.len() >= MAX_LISTENERS {
        return Err(rt.throw_range_error("too many event listeners"));
    }
    let l = rt.create_host_object(None, LISTENER_TAG, 0);
    let mut f = 0;
    for (on, bit) in [(capture, CAPTURE), (once, ONCE), (passive, PASSIVE)] {
        if on {
            f |= bit;
        }
    }
    let ty = rt.create_string(&type_);
    rt.set_host_slot(l, CALLBACK, callback);
    rt.set_host_slot(l, TYPE, ty);
    rt.set_host_slot(l, FLAGS, Value::number(f64::from(f)));
    match existing.last() {
        Some(&last) => {
            rt.set_host_slot(last, NEXT, Value::object(l));
        }
        None => set_head(rt, t, Value::object(l))?,
    }
    Ok(())
}

pub(crate) fn remove_event_listener(
    rt: &mut Runtime,
    this: ObjRef,
    type_: String,
    callback: Option<Value>,
    options_v: Value,
) -> Result<(), Exception> {
    let (capture, _, _) = options(rt, options_v)?;
    let Some(callback) = callback.filter(|v| !v.is_nullish()) else {
        return Ok(());
    };
    let t = Target::of(rt, this);
    if let Some(l) = find(rt, t, &type_, callback, capture)? {
        unlink(rt, t, l)?;
    }
    Ok(())
}

pub(crate) fn dispatch_event(
    rt: &mut Runtime,
    this: ObjRef,
    ev: ObjRef,
) -> Result<bool, Exception> {
    if event::is_dispatching(rt, ev) || !event::is_initialized(rt, ev) {
        return Err(rt.throw_type_error(
            "InvalidStateError: the event is already being dispatched or was not initialized",
        ));
    }
    event::set_trusted(rt, ev, false);
    let t = Target::of(rt, this);
    dispatch(rt, t, ev)
}

/// The event path of `t`: itself, then its ancestors, the document and the window.
pub(crate) fn path(rt: &mut Runtime, t: Target, type_: &str) -> Result<Vec<Target>, Exception> {
    let Target::Object(o) = t else {
        return Ok(vec![Target::Window]);
    };
    let node = rt.host_info(Value::object(o)).and_then(|(tag, id)| {
        let iface = InterfaceId::from_tag(tag)?;
        if iface.inherits(InterfaceId::Node) {
            node_from_host_id(id)
        } else {
            None
        }
    });
    let Some(node) = node else {
        return Ok(vec![t]);
    };
    let (chain, connected) = with_state(rt, |s: &mut WebState| {
        let mut chain: Vec<NodeId> = Vec::new();
        let mut cur = s.document.get(node);
        while let Some(n) = cur {
            if chain.len() >= MAX_PATH {
                break;
            }
            chain.push(n.id());
            cur = n.parent();
        }
        let connected = chain.last() == Some(&s.document.root());
        (chain, connected)
    })?;
    let mut out = vec![t];
    for &n in chain.iter().skip(1) {
        // A node without a wrapper has no listeners; its wrapper is made only if needed.
        let id = crate::state::node_host_id(n);
        if let Some(w) = rt.wrapper(id) {
            out.push(Target::Object(w));
        } else if Some(&n) == chain.last() && connected {
            if let Some(w) = wrap_node(rt, n)?.as_object() {
                out.push(Target::Object(w));
            }
        }
    }
    // The document's parent is the window, except for `load` (HTML §8.1.8.1).
    if connected && type_ != "load" {
        out.push(Target::Window);
    }
    Ok(out)
}

/// Dispatch `ev` (already initialized) to `t`; `true` unless a listener canceled it.
pub(crate) fn dispatch(rt: &mut Runtime, t: Target, ev: ObjRef) -> Result<bool, Exception> {
    let type_ = event::type_(rt, ev)?;
    let path = path(rt, t, &type_)?;
    event::begin_dispatch(rt, ev, t.value(rt));
    let r = run_passes(rt, &path, ev, &type_);
    event::end_dispatch(rt, ev);
    r?;
    Ok(!event::default_prevented(rt, ev)?)
}

fn run_passes(rt: &mut Runtime, path: &[Target], ev: ObjRef, type_: &str) -> Result<(), Exception> {
    // Capturing: from the top down to the target.
    for (i, &cur) in path.iter().enumerate().rev() {
        let phase = if i == 0 {
            event::AT_TARGET
        } else {
            event::CAPTURING_PHASE
        };
        invoke(rt, cur, ev, type_, phase, true)?;
        if event::propagation_stopped(rt, ev) {
            return Ok(());
        }
    }
    // Bubbling: the target, then up if the event bubbles.
    let bubbles = event::bubbles(rt, ev)?;
    for (i, &cur) in path.iter().enumerate() {
        if i > 0 && !bubbles {
            break;
        }
        let phase = if i == 0 {
            event::AT_TARGET
        } else {
            event::BUBBLING_PHASE
        };
        invoke(rt, cur, ev, type_, phase, false)?;
        if event::propagation_stopped(rt, ev) {
            return Ok(());
        }
    }
    Ok(())
}

/// Run the listeners of `cur` for this pass (capture listeners in the capturing pass, the
/// others in the bubbling pass), then its `on<type>` handler in the bubbling pass.
fn invoke(
    rt: &mut Runtime,
    cur: Target,
    ev: ObjRef,
    type_: &str,
    phase: u16,
    capturing: bool,
) -> Result<(), Exception> {
    event::set_current(rt, ev, cur.value(rt), phase);
    for l in listeners(rt, cur)? {
        let f = flags(rt, l);
        if f & REMOVED != 0 || (f & CAPTURE != 0) != capturing {
            continue;
        }
        let ty = rt.host_slot(l, TYPE);
        if rt.string_contents(ty).as_deref() != Some(type_) {
            continue;
        }
        if f & ONCE != 0 {
            unlink(rt, cur, l)?;
        }
        let callback = rt.host_slot(l, CALLBACK);
        event::set_passive(rt, ev, f & PASSIVE != 0);
        let r = call_listener(rt, callback, cur.value(rt), ev);
        event::set_passive(rt, ev, false);
        report(rt, r)?;
        if event::immediate_stopped(rt, ev) {
            return Ok(());
        }
    }
    if !capturing {
        let holder = match cur {
            Target::Window => rt.global_object(),
            Target::Object(o) => o,
        };
        let handler = rt.get_property(holder, &format!("on{type_}"));
        if let Ok(h) = handler {
            if rt.is_callable_value(h) {
                let r = rt.call_function(h, cur.value(rt), &[Value::object(ev)]);
                // A handler returning `false` cancels the event (HTML §8.1.8.1).
                let r = r.map(|v| {
                    if v == Value::FALSE {
                        event::cancel(rt, ev);
                    }
                });
                report(rt, r)?;
            }
        }
    }
    Ok(())
}

fn call_listener(
    rt: &mut Runtime,
    callback: Value,
    this: Value,
    ev: ObjRef,
) -> Result<(), Exception> {
    if rt.is_callable_value(callback) {
        rt.call_function(callback, this, &[Value::object(ev)])?;
        return Ok(());
    }
    let Some(o) = callback.as_object() else {
        return Ok(());
    };
    let handle = rt.get_property(o, "handleEvent")?;
    if !rt.is_callable_value(handle) {
        return Err(rt.throw_type_error("handleEvent is not a function"));
    }
    rt.call_function(handle, callback, &[Value::object(ev)])?;
    Ok(())
}

/// Report an exception a listener threw (HTML "report the exception") and go on; a
/// termination stops the dispatch.
pub(crate) fn report(rt: &mut Runtime, r: Result<(), Exception>) -> Result<(), Exception> {
    let Err(e) = r else {
        return Ok(());
    };
    if e.thrown().is_none() {
        return Err(e);
    }
    let msg = match rt.describe(e) {
        EvalError::Thrown { message, .. } => format!("Uncaught {message}"),
        // Checked above: only a thrown value reaches here.
        EvalError::Terminated(_) | EvalError::Syntax(_) => "Uncaught exception".to_owned(),
    };
    with_state(rt, |s| s.hooks.console(ConsoleLevel::Error, &msg))
}
