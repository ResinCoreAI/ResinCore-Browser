//! `CSSStyleDeclaration` (CSSOM §6.6) for an element's inline style: the declarations are
//! read from and written back to the `style` attribute, so the cascade sees them. Values are
//! kept as written (no parsing or normalization; the cascade drops what it cannot use).

use std::sync::OnceLock;

use resincore_dom::NodeId;
use resincore_script::vm::{Exception, HostCall, ObjRef, Runtime, Value};

use super::element::{reflect, set_reflect};
use crate::binding::{self, object_node};
use crate::generated::InterfaceId;

/// Properties scripts commonly set that the style engine may not know yet: they still
/// round-trip through the `style` attribute.
const EXTRA_PROPERTIES: &[&str] = &[
    "align-content",
    "align-items",
    "align-self",
    "animation",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-timing-function",
    "aspect-ratio",
    "backdrop-filter",
    "backface-visibility",
    "background",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position",
    "background-repeat",
    "background-size",
    "border",
    "border-bottom",
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-color",
    "border-left",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-radius",
    "border-right",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-style",
    "border-top",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "border-width",
    "bottom",
    "box-shadow",
    "box-sizing",
    "caret-color",
    "clear",
    "clip",
    "clip-path",
    "color",
    "column-gap",
    "columns",
    "content",
    "cursor",
    "direction",
    "display",
    "fill",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "float",
    "font",
    "font-family",
    "font-feature-settings",
    "font-size",
    "font-style",
    "font-variant",
    "font-weight",
    "gap",
    "grid",
    "grid-area",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-auto-rows",
    "grid-column",
    "grid-column-end",
    "grid-column-start",
    "grid-row",
    "grid-row-end",
    "grid-row-start",
    "grid-template",
    "grid-template-areas",
    "grid-template-columns",
    "grid-template-rows",
    "height",
    "inset",
    "isolation",
    "justify-content",
    "justify-items",
    "justify-self",
    "left",
    "letter-spacing",
    "line-height",
    "list-style",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "mask",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "mix-blend-mode",
    "object-fit",
    "object-position",
    "opacity",
    "order",
    "outline",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow",
    "overflow-wrap",
    "overflow-x",
    "overflow-y",
    "overscroll-behavior",
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "perspective",
    "place-content",
    "place-items",
    "pointer-events",
    "position",
    "resize",
    "right",
    "row-gap",
    "scroll-behavior",
    "stroke",
    "stroke-width",
    "table-layout",
    "text-align",
    "text-decoration",
    "text-indent",
    "text-overflow",
    "text-shadow",
    "text-transform",
    "top",
    "touch-action",
    "transform",
    "transform-origin",
    "transition",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "user-select",
    "vertical-align",
    "visibility",
    "white-space",
    "width",
    "will-change",
    "word-break",
    "word-spacing",
    "word-wrap",
    "writing-mode",
    "z-index",
    "-webkit-line-clamp",
    "-webkit-box-orient",
    "-webkit-user-select",
    "-webkit-transform",
    "-webkit-transition",
    "-webkit-appearance",
    "appearance",
    "content-visibility",
    "contain",
];

/// Every property with an attribute on `CSSStyleDeclaration.prototype`, without repeats.
pub(crate) fn css_property_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut v: Vec<&'static str> = resincore_css::property_names()
            .chain(EXTRA_PROPERTIES.iter().copied())
            .filter(|n| !n.is_empty())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    })
}

/// One declaration of the inline style.
struct Decl {
    name: String,
    value: String,
    important: bool,
}

/// Split declarations at top-level `;` (not inside quotes, parentheses or brackets).
fn parse(text: &str) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut parts = Vec::new();
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (_, '\\') => escaped = true,
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = (depth - 1).max(0),
            (None, ';') if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    for p in parts {
        let Some((name, value)) = p.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let name = if name.starts_with("--") {
            name.to_string()
        } else {
            name.to_ascii_lowercase()
        };
        let mut value = value.trim();
        let mut important = false;
        if let Some(i) = value.to_ascii_lowercase().rfind("!important") {
            if value[i..].trim().eq_ignore_ascii_case("!important") {
                important = true;
                value = value[..i].trim_end();
            }
        }
        if name.is_empty() || value.is_empty() {
            continue;
        }
        out.retain(|d| d.name != name);
        out.push(Decl {
            name,
            value: value.to_string(),
            important,
        });
    }
    out
}

fn serialize(list: &[Decl]) -> String {
    let mut s = String::new();
    for d in list {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&d.name);
        s.push_str(": ");
        s.push_str(&d.value);
        if d.important {
            s.push_str(" !important");
        }
        s.push(';');
    }
    s
}

fn load(rt: &mut Runtime, this: ObjRef) -> Result<(NodeId, Vec<Decl>), Exception> {
    let el = object_node(rt, this)?;
    let text = reflect(rt, el, "style")?;
    Ok((el, parse(&text)))
}

fn save(rt: &mut Runtime, el: NodeId, list: &[Decl]) -> Result<(), Exception> {
    set_reflect(rt, el, "style", &serialize(list))
}

/// A property name as CSSOM looks it up: custom properties as written, others lowercased.
fn norm(name: &str) -> String {
    if name.starts_with("--") {
        name.to_string()
    } else {
        name.to_ascii_lowercase()
    }
}

fn set(
    rt: &mut Runtime,
    this: ObjRef,
    name: &str,
    value: &str,
    important: bool,
) -> Result<(), Exception> {
    let (el, mut list) = load(rt, this)?;
    let name = norm(name);
    let value = value.trim();
    if value.is_empty() {
        list.retain(|d| d.name != name);
    } else if let Some(d) = list.iter_mut().find(|d| d.name == name) {
        d.value = value.to_string();
        d.important = important;
    } else {
        list.push(Decl {
            name,
            value: value.to_string(),
            important,
        });
    }
    save(rt, el, &list)
}

fn get(rt: &mut Runtime, this: ObjRef, name: &str) -> Result<String, Exception> {
    let name = norm(name);
    Ok(load(rt, this)?
        .1
        .into_iter()
        .find(|d| d.name == name)
        .map(|d| d.value)
        .unwrap_or_default())
}

pub(crate) fn css_text(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    Ok(serialize(&load(rt, this)?.1))
}

pub(crate) fn set_css_text(rt: &mut Runtime, this: ObjRef, text: String) -> Result<(), Exception> {
    let el = object_node(rt, this)?;
    save(rt, el, &parse(&text))
}

pub(crate) fn length(rt: &mut Runtime, this: ObjRef) -> Result<u32, Exception> {
    Ok(load(rt, this)?.1.len() as u32)
}

pub(crate) fn item(rt: &mut Runtime, this: ObjRef, index: u32) -> Result<String, Exception> {
    Ok(load(rt, this)?
        .1
        .into_iter()
        .nth(index as usize)
        .map(|d| d.name)
        .unwrap_or_default())
}

pub(crate) fn get_property_value(
    rt: &mut Runtime,
    this: ObjRef,
    name: String,
) -> Result<String, Exception> {
    get(rt, this, &name)
}

pub(crate) fn get_property_priority(
    rt: &mut Runtime,
    this: ObjRef,
    name: String,
) -> Result<String, Exception> {
    let name = norm(&name);
    let important = load(rt, this)?
        .1
        .iter()
        .any(|d| d.name == name && d.important);
    Ok(if important {
        "important".into()
    } else {
        String::new()
    })
}

pub(crate) fn set_property(
    rt: &mut Runtime,
    this: ObjRef,
    name: String,
    value: Value,
    priority: String,
) -> Result<(), Exception> {
    let value = if value.is_nullish() {
        String::new()
    } else {
        rt.convert_to_string(value)?
    };
    let important = priority.eq_ignore_ascii_case("important");
    if !priority.is_empty() && !important {
        return Ok(());
    }
    set(rt, this, &name, &value, important)
}

pub(crate) fn remove_property(
    rt: &mut Runtime,
    this: ObjRef,
    name: String,
) -> Result<String, Exception> {
    let old = get(rt, this, &name)?;
    set(rt, this, &name, "", false)?;
    Ok(old)
}

pub(crate) fn css_float(rt: &mut Runtime, this: ObjRef) -> Result<String, Exception> {
    get(rt, this, "float")
}

pub(crate) fn set_css_float(rt: &mut Runtime, this: ObjRef, v: String) -> Result<(), Exception> {
    set(rt, this, "float", &v, false)
}

fn this_style(rt: &mut Runtime, call: &HostCall) -> Result<ObjRef, Exception> {
    binding::this_platform_object(rt, call, InterfaceId::CSSStyleDeclaration)
}

fn property_name(rt: &mut Runtime, call: &HostCall) -> Result<&'static str, Exception> {
    match css_property_names().get(call.data as usize) {
        Some(n) => Ok(n),
        None => Err(rt.throw_type_error("unknown CSS property")),
    }
}

/// Getter of a CSS property attribute.
pub(crate) fn property_get(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let this = this_style(rt, call)?;
    let name = property_name(rt, call)?;
    let v = get(rt, this, name)?;
    Ok(rt.create_string(&v))
}

/// Setter of a CSS property attribute (`null` clears it, like `""`).
pub(crate) fn property_set(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let this = this_style(rt, call)?;
    let name = property_name(rt, call)?;
    let v = call.arg(0);
    let v = if v.is_nullish() {
        String::new()
    } else {
        rt.convert_to_string(v)?
    };
    set(rt, this, name, &v, false)?;
    Ok(Value::UNDEFINED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_round_trip() {
        let l = parse("color: red; background: url(\"a;b\") ; --X: 1;width:2px !important;;bad");
        assert_eq!(
            serialize(&l),
            "color: red; background: url(\"a;b\"); --X: 1; width: 2px !important;"
        );
    }
}
