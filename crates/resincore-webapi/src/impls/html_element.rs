//! `HTMLElement` (HTML §3.2.8) with the `HTMLOrSVGElement` and `ElementCSSInlineStyle`
//! mixins: global attributes, `click()`, focus, `tabIndex` and `style`.

use resincore_common::atoms;
use resincore_dom::{Namespace, NodeId, NodeKind};
use resincore_script::vm::{Exception, ObjRef, Runtime, Value};

use super::event_target::{Target, dispatch};
use super::{forms, node, ui_events, with_doc, with_node, with_state};
use crate::UiEvent;
use crate::binding::{node_bound_object, wrap_node};
use crate::generated::InterfaceId;
use crate::state::MAX_HOST_QUEUE;

/// Host slot of an element's wrapper that holds its `style`.
pub(crate) const STYLE_SLOT: usize = 17;

reflect_str!(title, set_title, "title");
reflect_str!(lang, set_lang, "lang");
reflect_str!(dir, set_dir, "dir");
reflect_bool!(hidden, set_hidden, "hidden");
reflect_str!(access_key, set_access_key, "accesskey");

pub(crate) fn draggable(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
    Ok(super::element::reflect(rt, this, "draggable")? == "true")
}

pub(crate) fn set_draggable(rt: &mut Runtime, this: NodeId, v: bool) -> Result<(), Exception> {
    super::element::set_reflect(rt, this, "draggable", if v { "true" } else { "false" })
}

pub(crate) fn content_editable(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    Ok(
        match super::element::reflect_opt(rt, this, "contenteditable")? {
            None => "inherit".into(),
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("true") => "true".into(),
            Some(v) if v.eq_ignore_ascii_case("plaintext-only") => "plaintext-only".into(),
            Some(_) => "false".into(),
        },
    )
}

pub(crate) fn set_content_editable(
    rt: &mut Runtime,
    this: NodeId,
    v: String,
) -> Result<(), Exception> {
    match v.to_ascii_lowercase().as_str() {
        "inherit" => super::element::remove_attribute(rt, this, "contenteditable".into()),
        "true" | "false" | "plaintext-only" => {
            super::element::set_reflect(rt, this, "contenteditable", &v.to_ascii_lowercase())
        }
        _ => Err(rt.throw_type_error("SyntaxError: invalid contentEditable value")),
    }
}

pub(crate) fn is_content_editable(rt: &mut Runtime, this: NodeId) -> Result<bool, Exception> {
    with_doc(rt, |d| {
        let Some(attr) = d.atoms().get("contenteditable") else {
            return false;
        };
        let mut cur = d.get(this);
        while let Some(n) = cur {
            if let Some(v) = n.attr(attr) {
                return v.is_empty() || !v.eq_ignore_ascii_case("false");
            }
            cur = n.parent();
        }
        false
    })
}

/// `innerText` without layout: the text content (rendering-aware text is WP-W4).
pub(crate) fn inner_text(rt: &mut Runtime, this: NodeId) -> Result<String, Exception> {
    Ok(node::text_content(rt, this)?.unwrap_or_default())
}

pub(crate) fn set_inner_text(rt: &mut Runtime, this: NodeId, v: String) -> Result<(), Exception> {
    node::set_text_content(rt, this, Some(v))
}

/// `click()` (HTML §6.4.4): a synthetic `click`; a checkbox or radio toggles first (and back
/// if the event is canceled); links and submit buttons ask the host to activate them.
pub(crate) fn click(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
    if with_node(rt, this, |n| {
        n.attr(atoms::DISABLED).is_some() && is_form_control(n)
    })? {
        return Ok(());
    }
    let check = check_kind(rt, this)?;
    let before = match check {
        Some(_) => Some(forms::checkedness(rt, this)?),
        None => None,
    };
    if let (Some(radio), Some(was)) = (check, before) {
        forms::set_checkedness(rt, this, if radio { true } else { !was })?;
    }
    let ev = ui_events::synthetic_click(rt)?;
    let target = target_of(rt, this)?;
    let not_canceled = dispatch(rt, target, ev)?;
    if !not_canceled {
        if let Some(was) = before {
            forms::set_checkedness(rt, this, was)?;
        }
        return Ok(());
    }
    if check.is_some() && before != Some(forms::checkedness(rt, this)?) {
        fire(
            rt,
            this,
            &UiEvent::Input {
                type_: "input",
                data: None,
                input_type: "",
            },
        )?;
        fire(rt, this, &UiEvent::Plain { type_: "change" })?;
        return Ok(());
    }
    if activatable(rt, this)? {
        with_state(rt, |s| {
            if s.activations.len() < MAX_HOST_QUEUE {
                s.activations.push(this);
            }
        })?;
    }
    Ok(())
}

fn is_form_control(n: resincore_dom::NodeRef<'_>) -> bool {
    [atoms::INPUT, atoms::BUTTON, atoms::SELECT, atoms::TEXTAREA]
        .iter()
        .any(|&a| n.is_html(a))
}

/// `Some(true)` for a radio, `Some(false)` for a checkbox.
fn check_kind(rt: &mut Runtime, el: NodeId) -> Result<Option<bool>, Exception> {
    if !with_node(rt, el, |n| n.is_html(atoms::INPUT))? {
        return Ok(None);
    }
    let t = super::element::reflect(rt, el, "type")?.to_ascii_lowercase();
    Ok(match t.as_str() {
        "radio" => Some(true),
        "checkbox" => Some(false),
        _ => None,
    })
}

/// Links with `href`, submit and reset buttons have an activation behaviour for the host.
fn activatable(rt: &mut Runtime, el: NodeId) -> Result<bool, Exception> {
    with_node(rt, el, |n| {
        if n.namespace() != Namespace::Html {
            return false;
        }
        if (n.is_html(atoms::A) || n.is_html(atoms::AREA)) && n.attr(atoms::HREF).is_some() {
            return true;
        }
        let ty = n.attr(atoms::TYPE).unwrap_or("").to_ascii_lowercase();
        if n.is_html(atoms::BUTTON) {
            return ty != "button";
        }
        n.is_html(atoms::INPUT) && matches!(ty.as_str(), "submit" | "image" | "reset")
    })
}

fn target_of(rt: &mut Runtime, el: NodeId) -> Result<Target, Exception> {
    match wrap_node(rt, el)?.as_object() {
        Some(o) => Ok(Target::Object(o)),
        None => Err(rt.throw_type_error("no wrapper")),
    }
}

/// Fire a trusted event at `el`.
pub(crate) fn fire(rt: &mut Runtime, el: NodeId, ev: &UiEvent<'_>) -> Result<bool, Exception> {
    let e = ui_events::trusted(rt, ev)?;
    let t = target_of(rt, el)?;
    dispatch(rt, t, e)
}

pub(crate) fn tab_index(rt: &mut Runtime, this: NodeId) -> Result<i32, Exception> {
    let default = with_node(rt, this, |n| {
        let focusable_by_default = is_form_control(n)
            || ((n.is_html(atoms::A) || n.is_html(atoms::AREA)) && n.attr(atoms::HREF).is_some());
        if focusable_by_default { 0 } else { -1 }
    })?;
    super::element::reflect_long(rt, this, "tabindex", default)
}

pub(crate) fn set_tab_index(rt: &mut Runtime, this: NodeId, v: i32) -> Result<(), Exception> {
    super::element::set_reflect(rt, this, "tabindex", &v.to_string())
}

/// Whether `el` can take focus: connected, and a link, an enabled control, an element with
/// `tabindex`, or editable.
fn focusable(rt: &mut Runtime, el: NodeId) -> Result<bool, Exception> {
    with_doc(rt, |d| {
        let Some(n) = d.get(el) else {
            return false;
        };
        if n.kind() != NodeKind::Element || !super::tree::connected(d, el) {
            return false;
        }
        if n.attr(atoms::TABINDEX).is_some() {
            return true;
        }
        if d.atoms()
            .get("contenteditable")
            .and_then(|a| n.attr(a))
            .is_some()
        {
            return true;
        }
        if is_form_control(n) {
            let hidden_input = n.is_html(atoms::INPUT)
                && n.attr(atoms::TYPE)
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
            return n.attr(atoms::DISABLED).is_none() && !hidden_input;
        }
        (n.is_html(atoms::A) || n.is_html(atoms::AREA)) && n.attr(atoms::HREF).is_some()
    })
}

/// Move focus to `to` (or clear it) and fire `blur`/`focusout` and `focus`/`focusin`
/// (HTML "focus update steps"). Used by script and by the host for the user's changes.
pub(crate) fn move_focus(rt: &mut Runtime, to: Option<NodeId>) -> Result<(), Exception> {
    let from = with_state(rt, |s| s.focus)?;
    if from == to {
        return Ok(());
    }
    with_state(rt, |s| s.focus = to)?;
    if let Some(f) = from.filter(|&f| with_doc(rt, |d| d.is_alive(f)).unwrap_or(false)) {
        fire(
            rt,
            f,
            &UiEvent::Focus {
                type_: "blur",
                related: to,
            },
        )?;
        fire(
            rt,
            f,
            &UiEvent::Focus {
                type_: "focusout",
                related: to,
            },
        )?;
    }
    if let Some(t) = to {
        fire(
            rt,
            t,
            &UiEvent::Focus {
                type_: "focus",
                related: from,
            },
        )?;
        fire(
            rt,
            t,
            &UiEvent::Focus {
                type_: "focusin",
                related: from,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn focus(rt: &mut Runtime, this: NodeId, _options: Value) -> Result<(), Exception> {
    if !focusable(rt, this)? {
        return Ok(());
    }
    with_state(rt, |s| s.focus_request = Some(Some(this)))?;
    move_focus(rt, Some(this))
}

pub(crate) fn blur(rt: &mut Runtime, this: NodeId) -> Result<(), Exception> {
    if with_state(rt, |s| s.focus)? != Some(this) {
        return Ok(());
    }
    with_state(rt, |s| s.focus_request = Some(None))?;
    move_focus(rt, None)
}

pub(crate) fn style(rt: &mut Runtime, this: NodeId) -> Result<Value, Exception> {
    let o: ObjRef = node_bound_object(rt, this, InterfaceId::CSSStyleDeclaration, STYLE_SLOT)?;
    Ok(Value::object(o))
}

/// `el.style = "…"` sets `cssText` ([PutForwards=cssText]).
pub(crate) fn set_style(rt: &mut Runtime, this: NodeId, v: Value) -> Result<(), Exception> {
    let text = rt.convert_to_string(v)?;
    let o = node_bound_object(rt, this, InterfaceId::CSSStyleDeclaration, STYLE_SLOT)?;
    super::css_style_declaration::set_css_text(rt, o, text)
}
