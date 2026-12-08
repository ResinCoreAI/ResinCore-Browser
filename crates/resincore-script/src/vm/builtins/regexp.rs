//! `RegExp` objects without a matcher: literals and `new RegExp` create objects with
//! `source`, `flags` and `toString`; `exec` and `test` throw until the RegExp engine
//! (WP-B2) lands.

use crate::vm::heap::{ObjClass, PropKey, WRITABLE};
use crate::vm::interp::CallInfo;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{StrRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let rp = rt.intr.regexp_proto;
    let c = rt.make_ctor("RegExp", 2, regexp_ctor, rp);
    rt.set_global_prop("RegExp", Value::object(c));
    let sk = rt.key("source");
    rt.define_getter(rp, sk, "source", source);
    let fk = rt.key("flags");
    rt.define_getter(rp, fk, "flags", flags);
    let bits: [(&str, crate::vm::interp::NativeFn); 6] = [
        ("dotAll", dot_all),
        ("global", global),
        ("ignoreCase", ignore_case),
        ("multiline", multiline),
        ("sticky", sticky),
        ("unicode", unicode),
    ];
    for (n, f) in bits {
        let k = rt.key(n);
        rt.define_getter(rp, k, n, f);
    }
    rt.define_method(rp, "toString", 0, to_string);
    rt.define_method(rp, "exec", 1, unsupported);
    rt.define_method(rp, "test", 1, unsupported);
}

fn valid_flags(units: &[u16]) -> bool {
    let mut seen = 0u8;
    for &u in units {
        let bit = match u {
            0x67 => 1,  // g
            0x69 => 2,  // i
            0x6D => 4,  // m
            0x73 => 8,  // s
            0x75 => 16, // u
            0x79 => 32, // y
            _ => return false,
        };
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    true
}

/// `RegExpCreate` for literals and the constructor.
pub(crate) fn create_regexp(rt: &mut Runtime, pattern: Value, flags: Value) -> JsResult<Value> {
    let p = if pattern.is_undefined() {
        rt.names.empty
    } else {
        rt.to_string(pattern)?
    };
    let f = if flags.is_undefined() {
        rt.names.empty
    } else {
        rt.to_string(flags)?
    };
    if !valid_flags(rt.heap.str_units(f)) {
        let fl = rt.rust_string(f);
        return Err(rt.throw(
            crate::vm::ops::ErrorType::Syntax,
            &format!("Invalid regular expression flags '{fl}'"),
        ));
    }
    let rp = rt.intr.regexp_proto;
    let o = rt.alloc_obj(
        Some(rp),
        ObjClass::RegExp {
            source: p,
            flags: f,
        },
    );
    let lk = PropKey::Str(rt.names.last_index);
    rt.put(o, lk, Value::number(0.0), WRITABLE);
    Ok(Value::object(o))
}

fn regexp_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut p = rt.arg(ci, 0);
    let mut f = rt.arg(ci, 1);
    if let Some((src, fl)) = regexp_parts(rt, p) {
        if ci.new_target.is_undefined() && f.is_undefined() {
            return Ok(p);
        }
        p = Value::string(src);
        if f.is_undefined() {
            f = Value::string(fl);
        }
    }
    let v = create_regexp(rt, p, f)?;
    if !ci.new_target.is_undefined() {
        let rp = rt.intr.regexp_proto;
        let proto = rt.proto_from_ctor(ci.new_target, rp)?;
        if let Some(o) = v.as_object().and_then(|o| rt.heap.obj_mut(o)) {
            o.proto = Some(proto);
        }
    }
    Ok(v)
}

fn regexp_parts(rt: &Runtime, v: Value) -> Option<(StrRef, StrRef)> {
    match &rt.heap.obj(v.as_object()?)?.class {
        ObjClass::RegExp { source, flags } => Some((*source, *flags)),
        _ => None,
    }
}

fn this_parts(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Option<(StrRef, StrRef)>> {
    if let Some(p) = regexp_parts(rt, ci.this) {
        return Ok(Some(p));
    }
    if ci.this == Value::object(rt.intr.regexp_proto) {
        return Ok(None);
    }
    Err(rt.type_error("RegExp.prototype getter called on incompatible receiver"))
}

fn source(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    match this_parts(rt, ci)? {
        Some((s, _)) if rt.heap.str_units(s).is_empty() => Ok(rt.new_str("(?:)")),
        Some((s, _)) => {
            // EscapeRegExpPattern: line terminators and unescaped `/`.
            let u = rt.heap.str_units(s).to_vec();
            let mut out = Vec::with_capacity(u.len());
            let mut esc = false;
            let mut class = false;
            for c in u {
                match c {
                    0x0A => out.extend("\\n".encode_utf16()),
                    0x0D => out.extend("\\r".encode_utf16()),
                    0x2028 => out.extend("\\u2028".encode_utf16()),
                    0x2029 => out.extend("\\u2029".encode_utf16()),
                    0x2F if !esc && !class => out.extend("\\/".encode_utf16()),
                    _ => out.push(c),
                }
                if !esc {
                    if c == 0x5B {
                        class = true;
                    } else if c == 0x5D {
                        class = false;
                    }
                }
                esc = !esc && c == 0x5C;
            }
            Ok(Value::string(rt.new_string_units(out)))
        }
        None => Ok(rt.new_str("(?:)")),
    }
}

fn flags(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("RegExp.prototype.flags getter called on non-object"));
    };
    let mut out = String::new();
    for (name, ch) in [
        ("global", 'g'),
        ("ignoreCase", 'i'),
        ("multiline", 'm'),
        ("dotAll", 's'),
        ("unicode", 'u'),
        ("sticky", 'y'),
    ] {
        let k = rt.key(name);
        let v = rt.get(o, k)?;
        if rt.to_boolean(v) {
            out.push(ch);
        }
    }
    Ok(rt.new_str(&out))
}

fn flag(rt: &mut Runtime, ci: &CallInfo, ch: u8) -> JsResult<Value> {
    match this_parts(rt, ci)? {
        Some((_, f)) => Ok(Value::bool(rt.heap.str_units(f).contains(&u16::from(ch)))),
        None => Ok(Value::UNDEFINED),
    }
}

fn dot_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b's')
}

fn global(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b'g')
}

fn ignore_case(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b'i')
}

fn multiline(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b'm')
}

fn sticky(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b'y')
}

fn unicode(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, b'u')
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("RegExp.prototype.toString called on non-object"));
    };
    let sk = rt.key("source");
    let s = rt.get(o, sk)?;
    let mut out = vec![u16::from(b'/')];
    out.extend(rt.to_units(s)?);
    out.push(u16::from(b'/'));
    let fk = rt.key("flags");
    let f = rt.get(o, fk)?;
    out.extend(rt.to_units(f)?);
    Ok(Value::string(rt.new_string_units(out)))
}

fn unsupported(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Err(rt.type_error("regular expression matching is not supported yet"))
}
