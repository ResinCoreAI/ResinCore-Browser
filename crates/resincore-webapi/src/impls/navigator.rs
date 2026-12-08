//! `Navigator` (HTML §8.9.1). The values come from [`crate::NavigatorInfo`], which the
//! embedder sets; the constant ones are what every current browser reports.

use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::with_state;

pub(crate) fn app_code_name(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok("Mozilla".into())
}

pub(crate) fn app_name(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok("Netscape".into())
}

pub(crate) fn app_version(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    let ua = user_agent(rt, this)?;
    Ok(ua.strip_prefix("Mozilla/").unwrap_or(&ua).to_string())
}

pub(crate) fn platform(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    with_state(rt, |s| s.navigator.platform.clone())
}

pub(crate) fn product(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok("Gecko".into())
}

pub(crate) fn product_sub(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok("20030107".into())
}

pub(crate) fn user_agent(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    with_state(rt, |s| s.navigator.user_agent.clone())
}

pub(crate) fn vendor(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok(String::new())
}

pub(crate) fn vendor_sub(_rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    Ok(String::new())
}

pub(crate) fn language(rt: &mut Runtime, _this: ObjRef) -> Result<String, Exception> {
    with_state(rt, |s| {
        s.navigator
            .languages
            .first()
            .cloned()
            .unwrap_or_else(|| "en-US".into())
    })
}

/// A new frozen array of the languages (the same object is not kept: scripts compare
/// contents, and `navigator.languages` changes only with the user's settings).
pub(crate) fn languages(rt: &mut Runtime, _this: ObjRef) -> Result<Value, Exception> {
    let langs = with_state(rt, |s| s.navigator.languages.clone())?;
    let array_ctor = rt.get_property(rt.global_object(), "Array")?;
    let items: Vec<Value> = langs.iter().map(|l| rt.create_string(l)).collect();
    let of = match array_ctor.as_object() {
        Some(a) => rt.get_property(a, "of")?,
        None => return Err(rt.throw_type_error("Array is not available")),
    };
    let arr = rt.call_function(of, array_ctor, &items)?;
    let object = rt.get_property(rt.global_object(), "Object")?;
    if let Some(o) = object.as_object() {
        let freeze = rt.get_property(o, "freeze")?;
        rt.call_function(freeze, object, &[arr])?;
    }
    Ok(arr)
}

pub(crate) fn on_line(_rt: &mut Runtime, _this: ObjRef) -> Result<bool, Exception> {
    Ok(true)
}

pub(crate) fn cookie_enabled(_rt: &mut Runtime, _this: ObjRef) -> Result<bool, Exception> {
    Ok(true)
}

pub(crate) fn pdf_viewer_enabled(_rt: &mut Runtime, _this: ObjRef) -> Result<bool, Exception> {
    Ok(false)
}

pub(crate) fn hardware_concurrency(rt: &mut Runtime, _this: ObjRef) -> Result<u32, Exception> {
    with_state(rt, |s| s.navigator.hardware_concurrency.max(1))
}
