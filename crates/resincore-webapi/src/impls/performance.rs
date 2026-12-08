//! `Performance` (High Resolution Time): `now()` is [`HostHooks::now`], the same clock as
//! animation-frame timestamps and `Event.timeStamp`.
//!
//! [`HostHooks::now`]: crate::HostHooks::now

use resincore_script::vm::{Exception, ObjRef, Runtime};

use super::with_state;

pub(crate) fn now(rt: &mut Runtime, _this: ObjRef) -> Result<f64, Exception> {
    with_state(rt, |s| s.hooks.now())
}

pub(crate) fn time_origin(rt: &mut Runtime, _this: ObjRef) -> Result<f64, Exception> {
    with_state(rt, |s| s.hooks.time_origin())
}
