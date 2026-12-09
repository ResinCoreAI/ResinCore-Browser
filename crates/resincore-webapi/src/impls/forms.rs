//! Form controls (HTML §4.10): `input`, `textarea`, `select`, `option`, `button`, `form`.
//!
//! The renderer owns what the user typed; the realm keeps a copy of each control's value and
//! checkedness once it differs from the default ([`crate::state::ControlState`]). The host
//! writes the user's edits in ([`crate::WebRealm::set_control_value`]) and reads script's
//! changes out ([`crate::WebRealm::take_control_changes`]). `value` and `checked` are
//! accessors on the prototypes, as React's value tracking expects.

use resincore_common::atoms;
use resincore_dom::{Namespace, NodeId, NodeRef};
use resincore_script::vm::{Exception, Runtime};

use super::element::{reflect, reflect_bool, set_reflect, set_reflect_bool};
use super::{with_doc, with_node, with_state};
use crate::state::{MAX_HOST_QUEUE, WebState};

/// The form owner of `el`: the `form` attribute's element, else the nearest form ancestor.
pub(crate) fn form_owner(rt: &mut Runtime, el: NodeId) -> Result<Option<NodeId>, Exception> {
    with_doc(rt, |d| {
        let n = d.get(el)?;
        if let Some(id) = d.atoms().get("form").and_then(|a| n.attr(a)) {
            let id_atom = d.atoms().get("id")?;
            return d
                .get(d.root())?
                .descendants()
                .find(|f| f.is_html(atoms::FORM) && f.attr(id_atom) == Some(id))
                .map(NodeRef::id);
        }
        let mut cur = n.parent();
        while let Some(p) = cur {
            if p.is_html(atoms::FORM) {
                return Some(p.id());
            }
            cur = p.parent();
        }
        None
    })
}

fn state<R>(rt: &mut Runtime, f: impl FnOnce(&mut WebState) -> R) -> Result<R, Exception> {
    with_state(rt, f)
}

/// `type` of an input, lowercased, `text` when missing or unknown-empty.
fn input_type(rt: &mut Runtime, el: NodeId) -> Result<String, Exception> {
    let t = reflect(rt, el, "type")?.to_ascii_lowercase();
    Ok(if t.is_empty() { "text".into() } else { t })
}

fn is_check(t: &str) -> bool {
    t == "checkbox" || t == "radio"
}

fn stored_value(rt: &mut Runtime, el: NodeId) -> Result<Option<String>, Exception> {
    state(rt, |s| s.controls.get(&el).and_then(|c| c.value.clone()))
}

fn store_value(rt: &mut Runtime, el: NodeId, v: String) -> Result<(), Exception> {
    state(rt, |s| {
        if s.controls.len() < MAX_HOST_QUEUE * 10 || s.controls.contains_key(&el) {
            s.controls.entry(el).or_default().value = Some(v);
            s.control_changed(el);
        }
    })
}

/// The checkedness of checkbox or radio `el`.
pub(crate) fn checkedness(rt: &mut Runtime, el: NodeId) -> Result<bool, Exception> {
    match state(rt, |s| s.controls.get(&el).and_then(|c| c.checked))? {
        Some(c) => Ok(c),
        None => reflect_bool(rt, el, "checked"),
    }
}

/// Set the checkedness of `el`; checking a radio unchecks the rest of its group.
pub(crate) fn set_checkedness(rt: &mut Runtime, el: NodeId, on: bool) -> Result<(), Exception> {
    let radio = input_type(rt, el)? == "radio";
    let mut group = Vec::new();
    if radio && on {
        let name = reflect(rt, el, "name")?;
        let owner = form_owner(rt, el)?;
        if !name.is_empty() {
            let candidates = with_doc(rt, |d| {
                let (Some(root), Some(name_atom), Some(type_atom)) = (
                    d.get(d.root()),
                    d.atoms().get("name"),
                    d.atoms().get("type"),
                ) else {
                    return Vec::new();
                };
                root.descendants()
                    .filter(|n| {
                        n.is_html(atoms::INPUT)
                            && n.id() != el
                            && n.attr(name_atom) == Some(name.as_str())
                            && n.attr(type_atom)
                                .is_some_and(|t| t.eq_ignore_ascii_case("radio"))
                    })
                    .map(NodeRef::id)
                    .collect::<Vec<_>>()
            })?;
            for c in candidates {
                if form_owner(rt, c)? == owner {
                    group.push(c);
                }
            }
        }
    }
    state(rt, |s| {
        s.controls.entry(el).or_default().checked = Some(on);
        s.control_changed(el);
        for g in group {
            s.controls.entry(g).or_default().checked = Some(false);
            s.control_changed(g);
        }
    })
}

pub(crate) mod input {
    use super::*;

    reflect_str!(accept, set_accept, "accept");
    reflect_str!(alt, set_alt, "alt");
    reflect_str!(autocomplete, set_autocomplete, "autocomplete");
    reflect_bool!(default_checked, set_default_checked, "checked");
    reflect_bool!(disabled, set_disabled, "disabled");
    reflect_str!(max, set_max, "max");
    reflect_str!(min, set_min, "min");
    reflect_bool!(multiple, set_multiple, "multiple");
    reflect_str!(name, set_name, "name");
    reflect_str!(pattern, set_pattern, "pattern");
    reflect_str!(placeholder, set_placeholder, "placeholder");
    reflect_bool!(read_only, set_read_only, "readonly");
    reflect_bool!(required, set_required, "required");
    reflect_str!(step, set_step, "step");
    reflect_str!(default_value, set_default_value, "value");
    form_owner!();

    pub(crate) fn checked(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
        checkedness(rt, this)
    }

    pub(crate) fn set_checked(rt: &mut Runtime, this: NodeId, v: bool) -> Result<(), Exception> {
        set_checkedness(rt, this, v)
    }

    pub(crate) fn max_length(rt: &mut Runtime, this: NodeId) -> Result<i32, Exception> {
        crate::impls::element::reflect_long(rt, this, "maxlength", -1)
    }

    pub(crate) fn set_max_length(rt: &mut Runtime, this: NodeId, v: i32) -> Result<(), Exception> {
        if v < 0 {
            return Err(rt.throw_type_error("IndexSizeError: negative maxLength"));
        }
        set_reflect(rt, this, "maxlength", &v.to_string())
    }

    pub(crate) fn type_(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        input_type(rt, this)
    }

    pub(crate) fn set_type(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        set_reflect(rt, this, "type", &v)
    }

    /// `value` (HTML §4.10.5.4): checkboxes and radios are in "default/on" mode, the rest
    /// in "value" mode.
    pub(crate) fn value(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        let t = input_type(rt, this)?;
        if is_check(&t) {
            let v = crate::impls::element::reflect_opt(rt, this, "value")?;
            return Ok(v.unwrap_or_else(|| "on".into()));
        }
        match stored_value(rt, this)? {
            Some(v) => Ok(v),
            None => {
                let v = reflect(rt, this, "value")?;
                Ok(if t == "hidden" {
                    v
                } else {
                    v.replace(['\r', '\n'], "")
                })
            }
        }
    }

    pub(crate) fn set_value(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        let t = input_type(rt, this)?;
        if is_check(&t) || t == "hidden" {
            return set_reflect(rt, this, "value", &v);
        }
        store_value(rt, this, v.replace(['\r', '\n'], ""))
    }

    pub(crate) fn select(_rt: &mut Runtime, _this: NodeId) -> Result<(), Exception> {
        Ok(())
    }
}

pub(crate) mod textarea {
    use super::*;

    reflect_bool!(disabled, set_disabled, "disabled");
    reflect_str!(name, set_name, "name");
    reflect_str!(placeholder, set_placeholder, "placeholder");
    reflect_bool!(read_only, set_read_only, "readonly");
    reflect_bool!(required, set_required, "required");
    form_owner!();

    pub(crate) fn type_(_rt: &mut Runtime, _this: NodeId) -> Result<String, Exception> {
        Ok("textarea".into())
    }

    pub(crate) fn default_value(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        Ok(crate::impls::node::text_content(rt, this)?.unwrap_or_default())
    }

    pub(crate) fn set_default_value(
        rt: &mut Runtime,
        this: NodeId,
        v: String,
    ) -> Result<(), Exception> {
        crate::impls::node::set_text_content(rt, this, Some(v))
    }

    pub(crate) fn value(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        match stored_value(rt, this)? {
            Some(v) => Ok(v),
            None => {
                let v = default_value(rt, this)?;
                // The parser drops one leading newline; a raw `\r\n` reads as `\n`.
                Ok(v.replace("\r\n", "\n").replace('\r', "\n"))
            }
        }
    }

    pub(crate) fn set_value(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        store_value(rt, this, v.replace("\r\n", "\n").replace('\r', "\n"))
    }

    pub(crate) fn select(_rt: &mut Runtime, _this: NodeId) -> Result<(), Exception> {
        Ok(())
    }
}

/// The `<option>` elements of select `el`, in tree order.
fn options(rt: &mut Runtime, el: NodeId) -> Result<Vec<NodeId>, Exception> {
    with_node(rt, el, |n| {
        n.descendants()
            .filter(|o| o.is_html(atoms::OPTION))
            .map(NodeRef::id)
            .collect()
    })
}

/// An option's value: its `value` attribute, else its text with whitespace collapsed.
fn option_value(rt: &mut Runtime, o: NodeId) -> Result<String, Exception> {
    match super::element::reflect_opt(rt, o, "value")? {
        Some(v) => Ok(v),
        None => option_text(rt, o),
    }
}

fn option_text(rt: &mut Runtime, o: NodeId) -> Result<String, Exception> {
    let t = super::node::text_content(rt, o)?.unwrap_or_default();
    Ok(t.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

/// The selected option of a single select: the script- or user-chosen value, else the last
/// option with `selected`, else the first option.
fn selected_option(rt: &mut Runtime, el: NodeId) -> Result<Option<NodeId>, Exception> {
    let opts = options(rt, el)?;
    if let Some(v) = stored_value(rt, el)? {
        for &o in &opts {
            if option_value(rt, o)? == v {
                return Ok(Some(o));
            }
        }
        return Ok(None);
    }
    let mut found = None;
    for &o in &opts {
        if reflect_bool(rt, o, "selected")? {
            found = Some(o);
        }
    }
    Ok(found.or_else(|| opts.first().copied()))
}

/// The select element an option belongs to.
fn select_of(rt: &mut Runtime, o: NodeId) -> Result<Option<NodeId>, Exception> {
    with_node(rt, o, |n| {
        let mut cur = n.parent();
        let mut steps = 0;
        while let Some(p) = cur {
            if p.is_html(atoms::SELECT) {
                return Some(p.id());
            }
            steps += 1;
            if steps > 2 || p.namespace() != Namespace::Html {
                return None;
            }
            cur = p.parent();
        }
        None
    })
}

pub(crate) mod select {
    use super::*;

    reflect_bool!(disabled, set_disabled, "disabled");
    reflect_bool!(multiple, set_multiple, "multiple");
    reflect_str!(name, set_name, "name");
    reflect_bool!(required, set_required, "required");
    form_owner!();

    pub(crate) fn type_(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        Ok(if reflect_bool(rt, this, "multiple")? {
            "select-multiple".into()
        } else {
            "select-one".into()
        })
    }

    pub(crate) fn length(rt: &mut Runtime, this: NodeId) -> Result<u32, Exception> {
        Ok(options(rt, this)?.len() as u32)
    }

    pub(crate) fn selected_index(rt: &mut Runtime, this: NodeId) -> Result<i32, Exception> {
        let sel = selected_option(rt, this)?;
        let opts = options(rt, this)?;
        Ok(sel
            .and_then(|s| opts.iter().position(|&o| o == s))
            .map_or(-1, |i| i as i32))
    }

    pub(crate) fn set_selected_index(
        rt: &mut Runtime,
        this: NodeId,
        i: i32,
    ) -> Result<(), Exception> {
        let opts = options(rt, this)?;
        let v = match usize::try_from(i).ok().and_then(|i| opts.get(i).copied()) {
            Some(o) => option_value(rt, o)?,
            None => String::new(),
        };
        store_value(rt, this, v)
    }

    pub(crate) fn value(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        match selected_option(rt, this)? {
            Some(o) => option_value(rt, o),
            None => Ok(String::new()),
        }
    }

    pub(crate) fn set_value(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        store_value(rt, this, v)
    }
}

pub(crate) mod option {
    use super::*;

    reflect_bool!(disabled, set_disabled, "disabled");
    reflect_bool!(default_selected, set_default_selected, "selected");

    pub(crate) fn label(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        match crate::impls::element::reflect_opt(rt, this, "label")? {
            Some(l) => Ok(l),
            None => option_text(rt, this),
        }
    }

    pub(crate) fn set_label(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        set_reflect(rt, this, "label", &v)
    }

    pub(crate) fn selected(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
        match select_of(rt, this)? {
            Some(s) => Ok(selected_option(rt, s)? == Some(this)),
            None => reflect_bool(rt, this, "selected"),
        }
    }

    pub(crate) fn set_selected(rt: &mut Runtime, this: NodeId, on: bool) -> Result<(), Exception> {
        match select_of(rt, this)? {
            Some(s) if on => {
                let v = option_value(rt, this)?;
                store_value(rt, s, v)
            }
            Some(_) => Ok(()),
            None => set_reflect_bool(rt, this, "selected", on),
        }
    }

    pub(crate) fn value(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        option_value(rt, this)
    }

    pub(crate) fn set_value(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        set_reflect(rt, this, "value", &v)
    }

    pub(crate) fn text(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        option_text(rt, this)
    }

    pub(crate) fn set_text(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        crate::impls::node::set_text_content(rt, this, Some(v))
    }

    pub(crate) fn index(rt: &mut Runtime, this: NodeId) -> Result<i32, Exception> {
        let Some(s) = select_of(rt, this)? else {
            return Ok(0);
        };
        let opts = options(rt, s)?;
        Ok(opts.iter().position(|&o| o == this).map_or(0, |i| i as i32))
    }
}

pub(crate) mod button {
    use super::*;

    reflect_bool!(disabled, set_disabled, "disabled");
    reflect_str!(name, set_name, "name");
    reflect_str!(value, set_value, "value");
    form_owner!();

    pub(crate) fn type_(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
        let t = reflect(rt, this, "type")?.to_ascii_lowercase();
        Ok(match t.as_str() {
            "reset" | "button" => t,
            _ => "submit".into(),
        })
    }

    pub(crate) fn set_type(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
        set_reflect(rt, this, "type", &v)
    }
}

pub(crate) mod form {
    use super::*;

    reflect_str!(accept_charset, set_accept_charset, "accept-charset");
    reflect_url!(action, set_action, "action");
    reflect_str!(enctype, set_enctype, "enctype");
    reflect_str!(method, set_method, "method");
    reflect_str!(name, set_name, "name");
    reflect_bool!(no_validate, set_no_validate, "novalidate");
    reflect_str!(target, set_target, "target");

    /// `submit()`: the host submits the form (no `submit` event, as specified).
    pub(crate) fn submit(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
        with_state(rt, |s| {
            if s.activations.len() < MAX_HOST_QUEUE {
                s.activations.push(this);
            }
        })
    }

    /// `requestSubmit()`: a cancelable `submit` event, then (unless cancelled) the host
    /// submits the form. The `submitter` argument is not read yet.
    pub(crate) fn request_submit(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
        let ev = crate::UiEvent::Plain { type_: "submit" };
        if crate::impls::html_element::fire(rt, this, &ev)? {
            submit(rt, this)?;
        }
        Ok(())
    }

    /// `reset()`: every control of the form goes back to its default.
    pub(crate) fn reset(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
        let controls = with_node(rt, this, |n| {
            n.descendants()
                .filter(|c| {
                    c.is_html(atoms::INPUT)
                        || c.is_html(atoms::TEXTAREA)
                        || c.is_html(atoms::SELECT)
                })
                .map(NodeRef::id)
                .collect::<Vec<_>>()
        })?;
        with_state(rt, |s| {
            for c in controls {
                s.controls.remove(&c);
                s.control_changed(c);
            }
        })
    }
}
