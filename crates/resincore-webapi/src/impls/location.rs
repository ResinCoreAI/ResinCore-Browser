//! `Location` (HTML §7.10.1): the parts of the document's URL. Navigating through
//! `location` is WP-W3.

use resincore_script::vm::{Exception, ObjRef, Runtime};
use resincore_url::Url;

use super::with_state;

fn url(rt: &mut Runtime) -> Result<Option<Url>, Exception> {
    with_state(rt, |s| Url::parse(&s.info.url).ok())
}

fn part(rt: &mut Runtime, f: impl FnOnce(&Url) -> String) -> Result<String, Exception> {
    Ok(url(rt)?.map(|u| f(&u)).unwrap_or_default())
}

pub(crate) fn href(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    with_state(rt, |s| s.info.url.clone())
}

pub(crate) fn origin(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| u.origin().ascii_serialization())
}

pub(crate) fn protocol(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| format!("{}:", u.scheme()))
}

pub(crate) fn host(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    })
}

pub(crate) fn hostname(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| u.host_str().unwrap_or("").to_string())
}

pub(crate) fn port(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| u.port().map(|p| p.to_string()).unwrap_or_default())
}

pub(crate) fn pathname(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| u.path().to_string())
}

pub(crate) fn search(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| match u.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    })
}

pub(crate) fn hash(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    part(rt, |u| match u.fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    })
}

pub(crate) fn to_string(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    href(rt, this)
}
