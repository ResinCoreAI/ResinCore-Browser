//! Runtime support for the generated bindings (phase-4 design §12.1): the interface table
//! types, installing interfaces into a realm, `this` checks and the WebIDL value
//! conversions that the generated code calls.

use resincore_dom::NodeId;
use resincore_script::vm::{
    ATTR_CONFIGURABLE, ATTR_ENUMERABLE, ATTR_WRITABLE, Exception, HostCall, HostFn, ObjRef,
    Runtime, Value,
};

use crate::generated::InterfaceId;
use crate::state::{WebState, node_from_host_id, node_host_id};

/// How an interface is exposed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InterfaceKind {
    /// An interface object and a prototype.
    Interface,
    /// `[Global]`: members live on the global object, whose prototype is the interface's.
    Global,
    /// A namespace: a plain object with operations.
    Namespace,
}

/// A regular attribute.
pub(crate) struct Attribute {
    pub(crate) name: &'static str,
    pub(crate) getter: HostFn,
    pub(crate) setter: Option<HostFn>,
}

/// A regular operation.
pub(crate) struct Operation {
    pub(crate) name: &'static str,
    pub(crate) length: usize,
    pub(crate) f: HostFn,
}

/// The binding table of one interface or namespace (generated).
pub(crate) struct Interface {
    pub(crate) name: &'static str,
    pub(crate) kind: InterfaceKind,
    pub(crate) constructor: Option<(HostFn, usize)>,
    pub(crate) constants: &'static [(&'static str, f64)],
    pub(crate) attributes: &'static [Attribute],
    pub(crate) operations: &'static [Operation],
}

impl InterfaceId {
    /// Whether `self` is `ancestor` or inherits from it.
    pub fn inherits(self, ancestor: InterfaceId) -> bool {
        let mut cur = Some(self);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = c.parent();
        }
        false
    }

    /// The host-object tag of the interface's objects.
    pub fn tag(self) -> u32 {
        self as u32
    }
}

const WC: u8 = ATTR_WRITABLE | ATTR_CONFIGURABLE;
const WEC: u8 = ATTR_WRITABLE | ATTR_ENUMERABLE | ATTR_CONFIGURABLE;
const EC: u8 = ATTR_ENUMERABLE | ATTR_CONFIGURABLE;

fn illegal_constructor(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    Err(rt.throw_type_error("Illegal constructor"))
}

/// Create the interface objects, prototypes and namespaces of every interface in `rt`'s
/// realm. Returns the prototype of each interface (indexed by [`InterfaceId`]); namespaces
/// have none.
pub(crate) fn install(rt: &mut Runtime) -> Result<[Option<ObjRef>; InterfaceId::COUNT], Exception> {
    let global = rt.global_object();
    let object_proto = rt.object_prototype();
    let function_proto = rt.function_prototype();
    let mut protos = [None; InterfaceId::COUNT];
    let mut ctors: [Option<ObjRef>; InterfaceId::COUNT] = [None; InterfaceId::COUNT];
    for id in InterfaceId::ALL {
        let t = id.table();
        if t.kind == InterfaceKind::Namespace {
            let ns = rt.create_object(Some(object_proto));
            for op in t.operations {
                let f = rt.create_host_function(op.name, op.length as u32, op.f, 0, false)?;
                rt.define_value(ns, op.name, Value::object(f), WEC);
            }
            rt.define_value(global, t.name, Value::object(ns), WC);
            continue;
        }
        let parent = id.parent();
        let parent_proto = parent
            .and_then(|p| protos[p as usize])
            .unwrap_or(object_proto);
        let proto = rt.create_object(Some(parent_proto));
        let (cf, clen) = t.constructor.unwrap_or((illegal_constructor, 0));
        let ctor = rt.create_host_function(t.name, clen as u32, cf, id.tag(), true)?;
        let ctor_proto = parent
            .and_then(|p| ctors[p as usize])
            .unwrap_or(function_proto);
        rt.set_prototype(ctor, Some(ctor_proto));
        rt.define_value(ctor, "prototype", Value::object(proto), 0);
        rt.define_value(proto, "constructor", Value::object(ctor), WC);
        for &(name, v) in t.constants {
            rt.define_value(ctor, name, Value::number(v), ATTR_ENUMERABLE);
            rt.define_value(proto, name, Value::number(v), ATTR_ENUMERABLE);
        }
        let target = if t.kind == InterfaceKind::Global {
            global
        } else {
            proto
        };
        for a in t.attributes {
            let g = rt.create_host_function(&format!("get {}", a.name), 0, a.getter, 0, false)?;
            let s = match a.setter {
                Some(f) => {
                    Some(rt.create_host_function(&format!("set {}", a.name), 1, f, 0, false)?)
                }
                None => None,
            };
            rt.define_accessor_property(target, a.name, Some(g), s, EC);
        }
        for op in t.operations {
            let f = rt.create_host_function(op.name, op.length as u32, op.f, 0, false)?;
            rt.define_value(target, op.name, Value::object(f), WEC);
        }
        rt.define_value(global, t.name, Value::object(ctor), WC);
        if t.kind == InterfaceKind::Global {
            rt.set_prototype(global, Some(proto));
        }
        protos[id as usize] = Some(proto);
        ctors[id as usize] = Some(ctor);
    }
    if let Some(proto) = protos[InterfaceId::CSSStyleDeclaration as usize] {
        install_css_properties(rt, proto)?;
    }
    Ok(protos)
}

/// The CSS property attributes of `CSSStyleDeclaration` (CSSOM §6.7.1): one accessor per
/// property, camel-cased (`backgroundColor`) and as written (`background-color`). The host
/// function's `data` is the index into the property list.
fn install_css_properties(rt: &mut Runtime, proto: ObjRef) -> Result<(), Exception> {
    use crate::impls::css_style_declaration::{css_property_names, property_get, property_set};
    for (i, &name) in css_property_names().iter().enumerate() {
        let i = i as u32;
        let g = rt.create_host_function(name, 0, property_get, i, false)?;
        let s = rt.create_host_function(name, 1, property_set, i, false)?;
        let camel = camel_case(name);
        rt.define_accessor_property(proto, &camel, Some(g), Some(s), EC);
        if camel != name {
            rt.define_accessor_property(proto, name, Some(g), Some(s), EC);
        }
    }
    Ok(())
}

/// CSSOM "CSS property to IDL attribute": `-webkit-x` → `webkitX`, `background-color` →
/// `backgroundColor`.
fn camel_case(name: &str) -> String {
    let name = name
        .strip_prefix("-webkit-")
        .map_or(name.to_string(), |r| format!("webkit-{r}"));
    let mut out = String::with_capacity(name.len());
    let mut up = false;
    for c in name.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

// ---------------------------------------------------------------------------- `this`

/// `this` of a member of a node interface: a wrapper of a live node implementing `iface`.
pub(crate) fn this_node(
    rt: &mut Runtime,
    call: &HostCall,
    iface: InterfaceId,
) -> Result<NodeId, Exception> {
    to_node(rt, call.this, iface).map_err(|_| illegal_invocation(rt))
}

/// `this` of a member of a non-node interface: a platform object implementing `iface`
/// (the global object counts as a `Window`).
pub(crate) fn this_platform_object(
    rt: &mut Runtime,
    call: &HostCall,
    iface: InterfaceId,
) -> Result<ObjRef, Exception> {
    let this = if call.this.is_undefined() {
        Value::object(rt.global_object())
    } else {
        call.this
    };
    to_platform_object(rt, this, iface).map_err(|_| illegal_invocation(rt))
}

/// `this` of a member of the global interface: `undefined` or the global object.
pub(crate) fn this_global(rt: &mut Runtime, call: &HostCall) -> Result<(), Exception> {
    if call.this.is_undefined() || call.this.as_object() == Some(rt.global_object()) {
        Ok(())
    } else {
        Err(illegal_invocation(rt))
    }
}

fn illegal_invocation(rt: &mut Runtime) -> Exception {
    rt.throw_type_error("Illegal invocation")
}

// ---------------------------------------------------------------------------- wrappers

/// The interface of the wrapper of `node`.
pub(crate) fn node_interface(rt: &Runtime, node: NodeId) -> InterfaceId {
    use resincore_dom::{Namespace, NodeKind};
    let kind = rt
        .host_state::<WebState>()
        .and_then(|s| s.document.get(node))
        .map(|n| (n.kind(), n.namespace(), n.local_name().to_string()));
    let Some((kind, ns, name)) = kind else {
        return InterfaceId::Node;
    };
    match kind {
        NodeKind::Element => match ns {
            Namespace::Html => html_interface(&name),
            Namespace::Svg => InterfaceId::SVGElement,
            _ => InterfaceId::Element,
        },
        NodeKind::Document => InterfaceId::Document,
        NodeKind::Text => InterfaceId::Text,
        NodeKind::Comment => InterfaceId::Comment,
        NodeKind::DocumentFragment => InterfaceId::DocumentFragment,
        NodeKind::DocumentType => InterfaceId::DocumentType,
    }
}

/// The interface of an HTML element named `name` (HTML §3.2.2 "element interface").
fn html_interface(name: &str) -> InterfaceId {
    match name {
        "script" => InterfaceId::HTMLScriptElement,
        "input" => InterfaceId::HTMLInputElement,
        "textarea" => InterfaceId::HTMLTextAreaElement,
        "select" => InterfaceId::HTMLSelectElement,
        "option" => InterfaceId::HTMLOptionElement,
        "button" => InterfaceId::HTMLButtonElement,
        "form" => InterfaceId::HTMLFormElement,
        "a" => InterfaceId::HTMLAnchorElement,
        "link" => InterfaceId::HTMLLinkElement,
        "img" => InterfaceId::HTMLImageElement,
        "iframe" => InterfaceId::HTMLIFrameElement,
        "template" => InterfaceId::HTMLTemplateElement,
        "style" => InterfaceId::HTMLStyleElement,
        "meta" => InterfaceId::HTMLMetaElement,
        "label" => InterfaceId::HTMLLabelElement,
        _ => InterfaceId::HTMLElement,
    }
}

/// The JavaScript wrapper of `node`: created on first use and cached in the weak wrapper
/// table, so the same node always gives the same object while that object lives.
pub(crate) fn wrap_node(rt: &mut Runtime, node: NodeId) -> Result<Value, Exception> {
    let id = node_host_id(node);
    if let Some(o) = rt.wrapper(id) {
        return Ok(Value::object(o));
    }
    let iface = node_interface(rt, node);
    let proto = rt.host_state::<WebState>().and_then(|s| s.proto(iface));
    let Some(proto) = proto else {
        return Err(rt.throw_type_error("no realm for this node"));
    };
    Ok(Value::object(rt.create_wrapper(
        Some(proto),
        iface.tag(),
        id,
    )))
}

// ---------------------------------------------------------------------------- conversions

/// A node implementing `iface` (WebIDL interface-type conversion).
pub(crate) fn to_node(rt: &mut Runtime, v: Value, iface: InterfaceId) -> Result<NodeId, Exception> {
    let node = rt.host_info(v).and_then(|(tag, id)| {
        let tag = InterfaceId::from_tag(tag)?;
        if tag.inherits(iface) && tag.inherits(InterfaceId::Node) {
            node_from_host_id(id)
        } else {
            None
        }
    });
    match node {
        Some(n) => Ok(n),
        None => Err(rt.throw_type_error(&format!("value is not of type '{iface:?}'"))),
    }
}

/// A platform object implementing `iface`; the global object implements `Window`.
pub(crate) fn to_platform_object(
    rt: &mut Runtime,
    v: Value,
    iface: InterfaceId,
) -> Result<ObjRef, Exception> {
    if let Some(o) = v.as_object() {
        let ok = if o == rt.global_object() {
            InterfaceId::Window.inherits(iface)
        } else {
            rt.host_info(v)
                .and_then(|(tag, _)| InterfaceId::from_tag(tag))
                .is_some_and(|t| t.inherits(iface))
        };
        if ok {
            return Ok(o);
        }
    }
    Err(rt.throw_type_error(&format!("value is not of type '{iface:?}'")))
}

/// The node a node-bound platform object (`classList`, `style`) stands for.
pub(crate) fn object_node(rt: &mut Runtime, o: ObjRef) -> Result<NodeId, Exception> {
    match rt
        .host_info(Value::object(o))
        .and_then(|(_, id)| node_from_host_id(id))
    {
        Some(n) => Ok(n),
        None => Err(illegal_invocation(rt)),
    }
}

/// A platform object of interface `iface` standing for `node`, cached in host slot `slot` of
/// the node's wrapper (so `el.style === el.style`).
pub(crate) fn node_bound_object(
    rt: &mut Runtime,
    node: NodeId,
    iface: InterfaceId,
    slot: usize,
) -> Result<ObjRef, Exception> {
    let w = wrap_node(rt, node)?;
    let Some(w) = w.as_object() else {
        return Err(rt.throw_type_error("no wrapper"));
    };
    if let Some(o) = rt.host_slot(w, slot).as_object() {
        return Ok(o);
    }
    let proto = rt.host_state::<WebState>().and_then(|s| s.proto(iface));
    let o = rt.create_host_object(proto, iface.tag(), node_host_id(node));
    rt.set_host_slot(w, slot, Value::object(o));
    Ok(o)
}

/// WebIDL `object`.
#[allow(dead_code)] // for IDL types the subset does not use yet
pub(crate) fn to_object(rt: &mut Runtime, v: Value) -> Result<ObjRef, Exception> {
    v.as_object()
        .ok_or_else(|| rt.throw_type_error("value is not an object"))
}

/// A callback function: any callable value.
pub(crate) fn to_callback_function(rt: &mut Runtime, v: Value) -> Result<Value, Exception> {
    if rt.is_callable_value(v) {
        Ok(v)
    } else {
        Err(rt.throw_type_error("value is not a function"))
    }
}

/// A callback interface: any object (a function, or an object with the operation).
pub(crate) fn to_callback_interface(rt: &mut Runtime, v: Value) -> Result<Value, Exception> {
    if v.is_object() {
        Ok(v)
    } else {
        Err(rt.throw_type_error("value is not an object"))
    }
}

/// ToNumber then the WebIDL integer conversion (truncate, wrap modulo 2^bits); NaN and
/// infinities give 0.
fn integer(rt: &mut Runtime, v: Value) -> Result<f64, Exception> {
    let n = rt.convert_to_number(v)?;
    Ok(if n.is_finite() { n.trunc() } else { 0.0 })
}

/// WebIDL `unsigned short`.
#[allow(dead_code)] // for IDL types the subset does not use yet
pub(crate) fn to_u16(rt: &mut Runtime, v: Value) -> Result<u16, Exception> {
    Ok(integer(rt, v)?.rem_euclid(65_536.0) as u16)
}

/// WebIDL `long`.
pub(crate) fn to_i32(rt: &mut Runtime, v: Value) -> Result<i32, Exception> {
    Ok(integer(rt, v)?.rem_euclid(4_294_967_296.0) as u32 as i32)
}

/// WebIDL `unsigned long`.
pub(crate) fn to_u32(rt: &mut Runtime, v: Value) -> Result<u32, Exception> {
    Ok(integer(rt, v)?.rem_euclid(4_294_967_296.0) as u32)
}

/// WebIDL `double` (restricted: NaN and infinities throw).
#[allow(dead_code)] // for IDL types the subset does not use yet
pub(crate) fn to_f64(rt: &mut Runtime, v: Value) -> Result<f64, Exception> {
    let n = rt.convert_to_number(v)?;
    if n.is_finite() {
        Ok(n)
    } else {
        Err(rt.throw_type_error("value is not a finite floating-point value"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inheritance() {
        assert!(InterfaceId::Element.inherits(InterfaceId::Node));
        assert!(InterfaceId::Element.inherits(InterfaceId::EventTarget));
        assert!(InterfaceId::Window.inherits(InterfaceId::EventTarget));
        assert!(!InterfaceId::Node.inherits(InterfaceId::Element));
        assert!(!InterfaceId::Event.inherits(InterfaceId::EventTarget));
        for id in InterfaceId::ALL {
            assert_eq!(InterfaceId::from_tag(id.tag()), Some(id));
            if let Some(p) = id.parent() {
                let pos = |x| InterfaceId::ALL.iter().position(|&y| y == x);
                assert!(pos(p) < pos(id), "{id:?} after its parent");
            }
        }
    }

    #[test]
    fn integer_conversions() {
        let mut rt = Runtime::new(Default::default());
        assert_eq!(to_u16(&mut rt, Value::number(65_537.9)).ok(), Some(1));
        assert_eq!(to_i32(&mut rt, Value::number(-1.5)).ok(), Some(-1));
        assert_eq!(
            to_i32(&mut rt, Value::number(2_147_483_648.0)).ok(),
            Some(i32::MIN)
        );
        assert_eq!(to_u32(&mut rt, Value::number(-1.0)).ok(), Some(u32::MAX));
        assert_eq!(to_u32(&mut rt, Value::number(f64::NAN)).ok(), Some(0));
        assert!(to_f64(&mut rt, Value::number(f64::INFINITY)).is_err());
    }
}
