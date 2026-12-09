//! WP-W4 (phase-4 design §12.2 level W6, ADR 0033): the native half of `w4.js`, the
//! library of rendering-related Web APIs: `matchMedia` and the viewport, geometry
//! (`getBoundingClientRect`, `offset*`, `client*`, `scroll*`), `getComputedStyle`,
//! `MessageChannel`/`postMessage` (posted-message tasks), `MutationObserver` (a journal of
//! the document's mutations), `IntersectionObserver`/`ResizeObserver` (evaluated by the
//! library at each rendering update), `requestIdleCallback`, `DOMParser` and
//! `Element.animate`.
//!
//! Layout is the host's: geometry and computed style come from
//! [`HostHooks::element_geometry`](crate::HostHooks::element_geometry) and
//! [`HostHooks::computed_style`](crate::HostHooks::computed_style), which lay the document out
//! again first if it changed.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use resincore_common::Atom;
use resincore_dom::{MutationRecord, Namespace, NodeId};
use resincore_script::vm::{Exception, HostCall, RootId, Runtime, Value};

use crate::hooks::{TaskId, TaskSource};
use crate::impls::with_state;
use crate::state::WebState;

/// The library's source (an expression: a function of `N`).
const SOURCE: &str = include_str!("w4.js");

/// Most mutation records kept for observers; older ones are dropped past it.
pub(crate) const MAX_MUTATIONS: usize = 100_000;
/// Most posted-message tasks waiting at once.
pub(crate) const MAX_TASKS: usize = 100_000;
/// Most rounds of mutation delivery in one microtask checkpoint (a callback that keeps
/// mutating what it observes stops there).
pub(crate) const MAX_DELIVERY_ROUNDS: usize = 100;

/// One journal entry.
#[derive(Clone, Debug)]
enum Entry {
    /// A child was inserted (`added`) or removed under `parent`.
    Child {
        parent: NodeId,
        node: NodeId,
        added: bool,
        prev: Option<NodeId>,
        next: Option<NodeId>,
    },
    /// An attribute changed.
    Attr {
        element: NodeId,
        ns: Namespace,
        name: Atom,
        old: Option<String>,
    },
    /// Text or comment data changed.
    Data { node: NodeId },
}

/// The document's mutations since the library last took them.
type Journal = Arc<Mutex<VecDeque<Entry>>>;

/// The mutation hook installed in the document while observers exist.
struct Recorder(Journal);

impl resincore_dom::MutationObserver for Recorder {
    fn on_mutation(&mut self, _version: u64, record: &MutationRecord<'_>) {
        let e = match *record {
            MutationRecord::Inserted {
                parent,
                node,
                prev,
                next,
            } => Entry::Child {
                parent,
                node,
                added: true,
                prev,
                next,
            },
            MutationRecord::Detached {
                parent,
                node,
                prev,
                next,
            } => Entry::Child {
                parent,
                node,
                added: false,
                prev,
                next,
            },
            MutationRecord::AttributeChanged {
                element,
                ns,
                name,
                old,
                ..
            } => Entry::Attr {
                element,
                ns,
                name,
                old: old.map(str::to_owned),
            },
            MutationRecord::CharacterData { node, .. } => Entry::Data { node },
            _ => return,
        };
        let mut j = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if j.len() >= MAX_MUTATIONS {
            j.pop_front();
        }
        j.push_back(e);
    }
}

/// What the library keeps in the realm's state.
#[derive(Default)]
pub(crate) struct W4State {
    /// The library's entry function (`N.setDispatcher`), rooted.
    dispatcher: Option<RootId>,
    /// The mutation journal, while a `MutationObserver` observes something.
    journal: Option<Journal>,
    next_task: u64,
    /// Posted-message tasks the host has not run yet.
    pending_tasks: usize,
}

type Native = fn(&mut Runtime, &HostCall) -> Result<Value, Exception>;

const NATIVES: &[(&str, Native)] = &[
    ("setDispatcher", set_dispatcher),
    ("viewport", viewport),
    ("media", media),
    ("geometry", geometry),
    ("style", style),
    ("scrollTo", scroll_to),
    ("queueTask", queue_task),
    ("observeMutations", observe_mutations),
    ("takeMutations", take_mutations),
    ("report", report),
];

/// Run the library in `rt` (once, after the WP-W3 library).
pub(crate) fn install(rt: &mut Runtime) -> Result<(), Exception> {
    let n = rt.create_object(None);
    for (name, f) in NATIVES {
        let func = rt.create_host_function(name, 0, *f, 0, false)?;
        rt.define_value(n, name, Value::object(func), 0);
    }
    let lib = rt.run_nested_script(SOURCE)?;
    rt.call_function(lib, Value::UNDEFINED, &[Value::object(n)])?;
    Ok(())
}

fn state<R>(rt: &mut Runtime, f: impl FnOnce(&mut WebState) -> R) -> Result<R, Exception> {
    with_state(rt, f)
}

fn num(rt: &mut Runtime, call: &HostCall, i: usize) -> Result<f64, Exception> {
    let v = rt.convert_to_number(call.arg(i))?;
    Ok(if v.is_finite() { v } else { 0.0 })
}

fn node_arg(rt: &mut Runtime, v: Value) -> Result<Option<NodeId>, Exception> {
    match v.as_object() {
        Some(o) => crate::binding::object_node(rt, o).map(Some),
        None => Ok(None),
    }
}

fn numbers(rt: &mut Runtime, items: &[f64]) -> Value {
    let vals = items.iter().map(|&x| Value::number(x)).collect();
    Value::object(rt.create_array(vals))
}

/// `N.setDispatcher(f)`: the function the realm calls for tasks, mutations and rendering
/// updates.
fn set_dispatcher(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let f = call.arg(0);
    if !rt.is_callable_value(f) {
        return Err(rt.throw_type_error("dispatcher is not callable"));
    }
    let Some(root) = rt.add_root(f) else {
        return Err(rt.throw_range_error("too many roots"));
    };
    if let Some(old) = state(rt, |s| s.w4.dispatcher.replace(root))? {
        rt.remove_root(old);
    }
    Ok(Value::UNDEFINED)
}

/// `N.viewport()`: `[width, height, scrollX, scrollY, devicePixelRatio]`.
fn viewport(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let v = state(rt, |s| s.hooks.viewport())?;
    Ok(numbers(
        rt,
        &[
            v.width,
            v.height,
            v.scroll_x,
            v.scroll_y,
            v.device_pixel_ratio,
        ],
    ))
}

/// `N.media(query)`: whether the media query list matches now.
fn media(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let q = rt.convert_to_string(call.arg(0))?;
    let v = state(rt, |s| s.hooks.viewport())?;
    Ok(Value::bool(resincore_css::media_matches(
        &q,
        v.width,
        v.height,
        resincore_css::MediaPrefs {
            reduced_motion: v.reduced_motion,
            color_scheme: v.color_scheme,
        },
    )))
}

/// `N.geometry(element)`: `null` without a layout, else `[rects, bt, br, bb, bl, scrollX,
/// scrollY, scrollWidth, scrollHeight, offsetParent, offsetLeft, offsetTop]` where `rects`
/// is a flat array of `x, y, width, height`.
fn geometry(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let Some(node) = node_arg(rt, call.arg(0))? else {
        return Ok(Value::NULL);
    };
    let g = state(rt, |s| s.hooks.element_geometry(&mut s.document, node))?;
    let Some(g) = g else {
        return Ok(Value::NULL);
    };
    let flat: Vec<f64> = g
        .rects
        .iter()
        .flat_map(|r| [r.x, r.y, r.width, r.height])
        .collect();
    let rects = numbers(rt, &flat);
    let parent = match g.offset_parent {
        Some(p) => crate::binding::wrap_node(rt, p)?,
        None => Value::NULL,
    };
    let mut items = vec![rects];
    items.extend(g.border.iter().map(|&b| Value::number(b)));
    items.extend(
        [g.scroll.0, g.scroll.1, g.scroll_size.0, g.scroll_size.1]
            .iter()
            .map(|&x| Value::number(x)),
    );
    items.push(parent);
    items.push(Value::number(g.offset.0));
    items.push(Value::number(g.offset.1));
    Ok(Value::object(rt.create_array(items)))
}

/// `N.style(element)`: computed values as a flat array of `property, value`.
fn style(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let Some(node) = node_arg(rt, call.arg(0))? else {
        return Ok(Value::object(rt.create_array(Vec::new())));
    };
    let pairs = state(rt, |s| s.hooks.computed_style(&mut s.document, node))?;
    let mut vals = Vec::with_capacity(pairs.len() * 2);
    for (k, v) in &pairs {
        vals.push(rt.create_string(k));
        vals.push(rt.create_string(v));
    }
    Ok(Value::object(rt.create_array(vals)))
}

/// `N.scrollTo(x, y, element?)`.
fn scroll_to(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let x = num(rt, call, 0)?;
    let y = num(rt, call, 1)?;
    let node = node_arg(rt, call.arg(2))?;
    state(rt, |s| s.hooks.scroll_to(&mut s.document, node, x, y))?;
    Ok(Value::UNDEFINED)
}

/// `N.queueTask()`: queue a posted-message task; its id (0 if too many are waiting).
fn queue_task(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let id = state(rt, |s| {
        if s.w4.pending_tasks >= MAX_TASKS {
            return 0;
        }
        s.w4.next_task = s.w4.next_task.wrapping_add(1).max(1);
        s.w4.pending_tasks += 1;
        let id = s.w4.next_task;
        s.hooks.queue_task(TaskSource::PostedMessage, TaskId(id));
        id
    })?;
    Ok(Value::number(id as f64))
}

/// `N.observeMutations(on)`: start (or stop) journaling the document's mutations.
fn observe_mutations(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let on = rt.convert_to_boolean(call.arg(0));
    state(rt, |s| {
        if on && s.w4.journal.is_none() {
            let j: Journal = Arc::new(Mutex::new(VecDeque::new()));
            s.document.set_observer(Some(Box::new(Recorder(j.clone()))));
            s.w4.journal = Some(j);
        } else if !on && s.w4.journal.is_some() {
            s.document.set_observer(None);
            s.w4.journal = None;
        }
    })?;
    Ok(Value::UNDEFINED)
}

/// Whether mutations are waiting for the library.
pub(crate) fn has_mutations(s: &WebState) -> bool {
    s.w4.journal
        .as_ref()
        .is_some_and(|j| !j.lock().unwrap_or_else(PoisonError::into_inner).is_empty())
}

/// `N.takeMutations()`: the journal as a flat array of records `[type, target, node,
/// prev, next, attributeName, attributeNamespace, oldValue]` (type 0 added child, 1 removed
/// child, 2 attribute, 3 character data). Records about nodes that no longer exist are
/// dropped.
fn take_mutations(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let entries: Vec<Entry> = state(rt, |s| match &s.w4.journal {
        Some(j) => j
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect(),
        None => Vec::new(),
    })?;
    let mut out = Vec::with_capacity(entries.len() * 8);
    for e in entries {
        let alive = |rt: &mut Runtime, n: NodeId| {
            rt.host_state::<WebState>()
                .is_some_and(|s| s.document.get(n).is_some())
        };
        let wrap = |rt: &mut Runtime, n: Option<NodeId>| -> Result<Value, Exception> {
            match n {
                Some(n) if alive(rt, n) => crate::binding::wrap_node(rt, n),
                _ => Ok(Value::NULL),
            }
        };
        match e {
            Entry::Child {
                parent,
                node,
                added,
                prev,
                next,
            } => {
                if !alive(rt, parent) || !alive(rt, node) {
                    continue;
                }
                out.push(Value::number(if added { 0.0 } else { 1.0 }));
                out.push(wrap(rt, Some(parent))?);
                out.push(wrap(rt, Some(node))?);
                out.push(wrap(rt, prev)?);
                out.push(wrap(rt, next)?);
                out.extend([Value::NULL, Value::NULL, Value::NULL]);
            }
            Entry::Attr {
                element,
                ns,
                name,
                old,
            } => {
                if !alive(rt, element) {
                    continue;
                }
                let name = state(rt, |s| s.document.atoms().resolve(name).to_owned())?;
                out.push(Value::number(2.0));
                out.push(wrap(rt, Some(element))?);
                out.extend([Value::NULL, Value::NULL, Value::NULL]);
                out.push(rt.create_string(&name));
                out.push(match ns {
                    Namespace::None => Value::NULL,
                    ns => rt.create_string(ns.url()),
                });
                out.push(match old {
                    Some(o) => rt.create_string(&o),
                    None => Value::NULL,
                });
            }
            Entry::Data { node } => {
                if !alive(rt, node) {
                    continue;
                }
                out.push(Value::number(3.0));
                out.push(wrap(rt, Some(node))?);
                out.extend([Value::NULL; 6]);
            }
        }
    }
    Ok(Value::object(rt.create_array(out)))
}

/// `N.report(e)`: report an exception a callback threw.
fn report(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let e = rt.throw_value(call.arg(0));
    crate::impls::event_target::report(rt, Err(e))?;
    Ok(Value::UNDEFINED)
}

/// Call the library's entry function with `args`.
pub(crate) fn dispatch(rt: &mut Runtime, args: &[Value]) -> Result<(), Exception> {
    let Some(root) = state(rt, |s| s.w4.dispatcher)? else {
        return Ok(());
    };
    let f = rt.root_value(root);
    rt.call_function(f, Value::UNDEFINED, args)?;
    Ok(())
}

/// The host ran posted-message task `id`.
pub(crate) fn task_ran(s: &mut WebState) {
    s.w4.pending_tasks = s.w4.pending_tasks.saturating_sub(1);
}
