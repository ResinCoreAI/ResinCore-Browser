//! `Window` (HTML §7.2): the global object's own attributes.

use resincore_dom::NodeId;
use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::{with_doc, with_state};
use crate::generated::InterfaceId;
use crate::state::{LOCATION, NAVIGATOR, PERFORMANCE};

pub(crate) fn window(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    Ok(rt.global_object())
}

pub(crate) fn self_(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    Ok(rt.global_object())
}

pub(crate) fn document(rt: &mut Runtime) -> Result<NodeId, Exception> {
    with_doc(rt, |d| d.root())
}

/// The window's one object of `iface` (made on first use and kept by a persistent root, so
/// `window.location === window.location`).
fn singleton(rt: &mut Runtime, index: usize, iface: InterfaceId) -> Result<ObjRef, Exception> {
    if let Some(o) = with_state(rt, |s| s.singletons[index])? {
        return Ok(o);
    }
    let Some(proto) = with_state(rt, |s| s.proto(iface))? else {
        return Err(rt.throw_type_error("no realm"));
    };
    let o = rt.create_host_object(Some(proto), iface.tag(), 0);
    if rt.add_root(Value::object(o)).is_none() {
        return Err(rt.throw_range_error("too many roots"));
    }
    with_state(rt, |s| s.singletons[index] = Some(o))?;
    Ok(o)
}

pub(crate) fn location(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    singleton(rt, LOCATION, InterfaceId::Location)
}

pub(crate) fn navigator(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    singleton(rt, NAVIGATOR, InterfaceId::Navigator)
}

pub(crate) fn performance(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    singleton(rt, PERFORMANCE, InterfaceId::Performance)
}
