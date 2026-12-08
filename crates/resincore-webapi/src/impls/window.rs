//! `Window` (HTML §7.2): the global object's own attributes.

use resincore_dom::NodeId;
use resincore_script::vm::{Exception, ObjRef, Runtime};

use super::with_doc;

pub(crate) fn window(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    Ok(rt.global_object())
}

pub(crate) fn self_(rt: &mut Runtime) -> Result<ObjRef, Exception> {
    Ok(rt.global_object())
}

pub(crate) fn document(rt: &mut Runtime) -> Result<NodeId, Exception> {
    with_doc(rt, |d| d.root())
}
