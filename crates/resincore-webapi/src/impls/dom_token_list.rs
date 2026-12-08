//! `DOMTokenList` (DOM §7.1) over an element's `class` attribute (`classList`).

use resincore_dom::NodeId;
use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::element::{reflect, set_reflect};
use crate::binding::object_node;

fn tokens(rt: &mut Runtime, this: ObjRef) -> Result<(NodeId, Vec<String>), Exception> {
    let el = object_node(rt, this)?;
    let v = reflect(rt, el, "class")?;
    let mut out: Vec<String> = Vec::new();
    for t in v.split_ascii_whitespace() {
        if !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    Ok((el, out))
}

fn store(rt: &mut Runtime, el: NodeId, list: &[String]) -> Result<(), Exception> {
    set_reflect(rt, el, "class", &list.join(" "))
}

/// DOM "validate a token".
fn check(rt: &mut Runtime, token: &str) -> Result<(), Exception> {
    if token.is_empty() {
        return Err(rt.throw_type_error("SyntaxError: the token is empty"));
    }
    if token.contains(|c: char| c.is_ascii_whitespace()) {
        return Err(rt.throw_type_error("InvalidCharacterError: the token has whitespace"));
    }
    Ok(())
}

fn strings(rt: &mut Runtime, values: Vec<Value>) -> Result<Vec<String>, Exception> {
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        let s = rt.convert_to_string(v)?;
        check(rt, &s)?;
        out.push(s);
    }
    Ok(out)
}

pub(crate) fn length(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
    Ok(tokens(rt, this)?.1.len() as u32)
}

pub(crate) fn item(
    rt: &mut Runtime,
    this: ObjRef,
    index: u32,
) -> Result<Option<String>, Exception> {
    Ok(tokens(rt, this)?.1.get(index as usize).cloned())
}

pub(crate) fn contains(rt: &mut Runtime, this: ObjRef, token: String) -> Result<bool, Exception> {
    Ok(tokens(rt, this)?.1.contains(&token))
}

pub(crate) fn add(rt: &mut Runtime, this: ObjRef, values: Vec<Value>) -> Result<(), Exception> {
    let add = strings(rt, values)?;
    let (el, mut list) = tokens(rt, this)?;
    for t in add {
        if !list.contains(&t) {
            list.push(t);
        }
    }
    store(rt, el, &list)
}

pub(crate) fn remove(rt: &mut Runtime, this: ObjRef, values: Vec<Value>) -> Result<(), Exception> {
    let remove = strings(rt, values)?;
    let (el, mut list) = tokens(rt, this)?;
    list.retain(|t| !remove.contains(t));
    store(rt, el, &list)
}

pub(crate) fn toggle(
    rt: &mut Runtime,
    this: ObjRef,
    token: String,
    force: Option<bool>,
) -> Result<bool, Exception> {
    check(rt, &token)?;
    let (el, mut list) = tokens(rt, this)?;
    let has = list.contains(&token);
    let want = force.unwrap_or(!has);
    if want && !has {
        list.push(token);
        store(rt, el, &list)?;
    } else if !want && has {
        list.retain(|t| *t != token);
        store(rt, el, &list)?;
    }
    Ok(want)
}

pub(crate) fn replace(
    rt: &mut Runtime,
    this: ObjRef,
    token: String,
    new: String,
) -> Result<bool, Exception> {
    check(rt, &token)?;
    check(rt, &new)?;
    let (el, mut list) = tokens(rt, this)?;
    let Some(i) = list.iter().position(|t| *t == token) else {
        return Ok(false);
    };
    if list.contains(&new) {
        list.remove(i);
    } else if let Some(slot) = list.get_mut(i) {
        *slot = new;
    }
    store(rt, el, &list)?;
    Ok(true)
}

pub(crate) fn value(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    let el = object_node(rt, this)?;
    reflect(rt, el, "class")
}

pub(crate) fn set_value(rt: &mut Runtime, this: ObjRef, v: String) -> Result<(), Exception> {
    let el = object_node(rt, this)?;
    set_reflect(rt, el, "class", &v)
}

pub(crate) fn to_string(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    value(rt, this)
}
