//! `EventTarget` (DOM §2.7). Listener storage and dispatch are WP-W2; until then these
//! throw, so a page that depends on events fails visibly instead of silently.

use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::not_yet;

pub(crate) fn add_event_listener(
    rt: &mut Runtime,
    _this: ObjRef,
    _type: String,
    _callback: Option<Value>,
    _options: Value,
) -> Result<(), Exception> {
    Err(not_yet(rt, "EventTarget.addEventListener", "WP-W2"))
}

pub(crate) fn remove_event_listener(
    rt: &mut Runtime,
    _this: ObjRef,
    _type: String,
    _callback: Option<Value>,
    _options: Value,
) -> Result<(), Exception> {
    Err(not_yet(rt, "EventTarget.removeEventListener", "WP-W2"))
}

pub(crate) fn dispatch_event(
    rt: &mut Runtime,
    _this: ObjRef,
    _event: ObjRef,
) -> Result<bool, Exception> {
    Err(not_yet(rt, "EventTarget.dispatchEvent", "WP-W2"))
}
