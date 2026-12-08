//! Timers, `queueMicrotask` and animation-frame registration (HTML §8.6, §8.1.7.3,
//! §8.10). The realm only registers callbacks (as persistent roots) and tells the host;
//! the host's event loop decides when they run (WP-W1) and calls back through
//! `WebRealm::fire_timer` and `WebRealm::run_animation_frame_callbacks`.

use resincore_script::vm::{Exception, Runtime, Value};

use super::with_state;
use crate::hooks::{ConsoleLevel, TimerId};
use crate::state::{MAX_FRAME_CALLBACKS, MAX_TIMERS, Timer};

fn start(
    rt: &mut Runtime,
    handler: Value,
    timeout: i32,
    args: Vec<Value>,
    repeat: bool,
) -> Result<i32, Exception> {
    if !rt.is_callable_value(handler) {
        // A string handler would be compiled as script; not supported (CSP-style refusal).
        with_state(rt, |s| {
            s.hooks.console(
                ConsoleLevel::Warn,
                "setTimeout/setInterval with a string handler is not supported",
            );
        })?;
        return Ok(0);
    }
    if with_state(rt, |s| s.timers.len())? >= MAX_TIMERS {
        return Err(rt.throw_range_error("too many timers"));
    }
    let mut roots = Vec::with_capacity(args.len() + 1);
    for v in std::iter::once(handler).chain(args) {
        match rt.add_root(v) {
            Some(r) => roots.push(r),
            None => {
                for r in roots {
                    rt.remove_root(r);
                }
                return Err(rt.throw_range_error("too many timers"));
            }
        }
    }
    let callback = roots.remove(0);
    with_state(rt, |s| {
        let mut id = s.next_timer;
        while s.timers.contains_key(&id) {
            id = if id == i32::MAX { 1 } else { id + 1 };
        }
        s.next_timer = if id == i32::MAX { 1 } else { id + 1 };
        s.timers.insert(
            id,
            Timer {
                callback,
                args: roots,
                repeat,
            },
        );
        s.hooks
            .set_timer(TimerId(id), timeout.max(0) as u32, repeat);
        id
    })
}

/// Forget timer `id` and release its roots (shared with `WebRealm::fire_timer`).
pub(crate) fn stop(rt: &mut Runtime, id: i32) -> Result<(), Exception> {
    let Some(t) = with_state(rt, |s| {
        let t = s.timers.remove(&id);
        if t.is_some() {
            s.hooks.clear_timer(TimerId(id));
        }
        t
    })?
    else {
        return Ok(());
    };
    rt.remove_root(t.callback);
    for r in t.args {
        rt.remove_root(r);
    }
    Ok(())
}

pub(crate) fn set_timeout(
    rt: &mut Runtime,
    handler: Value,
    timeout: i32,
    args: Vec<Value>,
) -> Result<i32, Exception> {
    start(rt, handler, timeout, args, false)
}

pub(crate) fn clear_timeout(rt: &mut Runtime, id: i32) -> Result<(), Exception> {
    stop(rt, id)
}

pub(crate) fn set_interval(
    rt: &mut Runtime,
    handler: Value,
    timeout: i32,
    args: Vec<Value>,
) -> Result<i32, Exception> {
    start(rt, handler, timeout, args, true)
}

pub(crate) fn clear_interval(rt: &mut Runtime, id: i32) -> Result<(), Exception> {
    stop(rt, id)
}

pub(crate) fn queue_microtask(rt: &mut Runtime, callback: Value) -> Result<(), Exception> {
    rt.enqueue_microtask(callback);
    Ok(())
}

pub(crate) fn request_animation_frame(rt: &mut Runtime, callback: Value) -> Result<u32, Exception> {
    if with_state(rt, |s| s.frames.len())? >= MAX_FRAME_CALLBACKS {
        return Err(rt.throw_range_error("too many animation frame callbacks"));
    }
    let Some(root) = rt.add_root(callback) else {
        return Err(rt.throw_range_error("too many animation frame callbacks"));
    };
    with_state(rt, |s| {
        let handle = s.next_frame;
        s.next_frame = s.next_frame.checked_add(1).unwrap_or(1);
        if s.frames.is_empty() {
            s.hooks.request_animation_frame();
        }
        s.frames.push((handle, root));
        handle
    })
}

pub(crate) fn cancel_animation_frame(rt: &mut Runtime, handle: u32) -> Result<(), Exception> {
    let removed = with_state(rt, |s| {
        let i = s.frames.iter().position(|&(h, _)| h == handle)?;
        Some(s.frames.remove(i).1)
    })?;
    if let Some(r) = removed {
        rt.remove_root(r);
    }
    Ok(())
}
