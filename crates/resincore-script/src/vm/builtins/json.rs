//! `JSON.parse` and `JSON.stringify` (ES2020, well-formed stringify).
//!
//! The parser is iterative (no recursion on input nesting). Stringify and the reviver walk
//! recurse on the value graph and are bounded by [`MAX_DEPTH`].

use crate::vm::heap::{CONFIGURABLE, ObjClass, PropKey};
use crate::vm::interp::CallInfo;
use crate::vm::jsstr::StrView;
use crate::vm::numconv::number_to_string;
use crate::vm::ops::MAX_STRING_LEN;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, ObjRef, Value};

/// Nesting bound for stringify and the reviver walk.
const MAX_DEPTH: usize = 256;

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let j = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.set_global_prop("JSON", Value::object(j));
    rt.define_method(j, "parse", 2, parse);
    rt.define_method(j, "stringify", 3, stringify);
    let tag = rt.names.sym_to_string_tag;
    let t = rt.new_str("JSON");
    rt.put(j, PropKey::Sym(tag), t, CONFIGURABLE);
}

// ---------------------------------------------------------------- parse

enum Frame {
    Array(Vec<Value>),
    Object(ObjRef, Option<PropKey>),
}

struct Parser<'a> {
    s: &'a [u16],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.s.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0A | 0x0D)) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(u16::from(c)) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn lit(&mut self, word: &str) -> bool {
        let w: Vec<u16> = word.encode_utf16().collect();
        if self.s.get(self.i..self.i + w.len()) == Some(&w[..]) {
            self.i += w.len();
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Option<Vec<u16>> {
        // Opening quote already consumed.
        let mut out = Vec::new();
        loop {
            let c = self.peek()?;
            self.i += 1;
            match c {
                0x22 => return Some(out),
                0x5C => {
                    let e = self.peek()?;
                    self.i += 1;
                    let u = match e {
                        0x22 => 0x22,
                        0x5C => 0x5C,
                        0x2F => 0x2F,
                        0x62 => 0x08,
                        0x66 => 0x0C,
                        0x6E => 0x0A,
                        0x72 => 0x0D,
                        0x74 => 0x09,
                        0x75 => {
                            let mut v = 0u16;
                            for _ in 0..4 {
                                let d = char::from_u32(self.peek()? as u32)?.to_digit(16)?;
                                v = v * 16 + d as u16;
                                self.i += 1;
                            }
                            v
                        }
                        _ => return None,
                    };
                    out.push(u);
                }
                c if c < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        self.eat(b'-');
        match self.peek() {
            Some(0x30) => self.i += 1,
            Some(0x31..=0x39) => {
                while matches!(self.peek(), Some(0x30..=0x39)) {
                    self.i += 1;
                }
            }
            _ => return None,
        }
        if self.eat(b'.') {
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return None;
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.i += 1;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !matches!(self.peek(), Some(0x30..=0x39)) {
                return None;
            }
            while matches!(self.peek(), Some(0x30..=0x39)) {
                self.i += 1;
            }
        }
        let text: String = self
            .s
            .get(start..self.i)?
            .iter()
            .map(|&c| c as u8 as char)
            .collect();
        text.parse().ok()
    }
}

fn syntax(rt: &mut Runtime, p: &Parser<'_>) -> crate::vm::runtime::Abrupt {
    let msg = if p.i >= p.s.len() {
        "Unexpected end of JSON input".to_string()
    } else {
        format!("Unexpected token in JSON at position {}", p.i)
    };
    rt.throw(crate::vm::ops::ErrorType::Syntax, &msg)
}

fn parse_text(rt: &mut Runtime, s: &[u16]) -> JsResult<Value> {
    let mut p = Parser { s, i: 0 };
    let mut stack: Vec<Frame> = Vec::new();
    let result;
    'value: loop {
        // Parse one value (or open a container).
        p.ws();
        let mut v = match p.peek() {
            Some(0x7B) => {
                p.i += 1;
                let o = rt.new_object();
                rt.root(Value::object(o));
                p.ws();
                if p.eat(b'}') {
                    Value::object(o)
                } else {
                    if !p.eat(b'"') {
                        return Err(syntax(rt, &p));
                    }
                    let Some(k) = p.string() else {
                        return Err(syntax(rt, &p));
                    };
                    p.ws();
                    if !p.eat(b':') {
                        return Err(syntax(rt, &p));
                    }
                    let key = rt.key_from_units(&k);
                    stack.push(Frame::Object(o, Some(key)));
                    rt.check_native_tick()?;
                    continue 'value;
                }
            }
            Some(0x5B) => {
                p.i += 1;
                p.ws();
                if p.eat(b']') {
                    Value::object(rt.new_array(Vec::new()))
                } else {
                    stack.push(Frame::Array(Vec::new()));
                    rt.check_native_tick()?;
                    continue 'value;
                }
            }
            Some(0x22) => {
                p.i += 1;
                let Some(u) = p.string() else {
                    return Err(syntax(rt, &p));
                };
                if u.len() <= 1 {
                    Value::string(rt.heap.intern(&u))
                } else {
                    Value::string(rt.new_string_units(u))
                }
            }
            Some(0x74) if p.lit("true") => Value::TRUE,
            Some(0x66) if p.lit("false") => Value::FALSE,
            Some(0x6E) if p.lit("null") => Value::NULL,
            Some(0x2D | 0x30..=0x39) => match p.number() {
                Some(n) => Value::number(n),
                None => return Err(syntax(rt, &p)),
            },
            _ => return Err(syntax(rt, &p)),
        };
        // Attach the value to its container; close containers as far as possible.
        loop {
            rt.root(v);
            match stack.last_mut() {
                None => {
                    result = v;
                    break 'value;
                }
                Some(Frame::Array(items)) => {
                    items.push(v);
                    p.ws();
                    if p.eat(b',') {
                        continue 'value;
                    }
                    if !p.eat(b']') {
                        return Err(syntax(rt, &p));
                    }
                    let Some(Frame::Array(items)) = stack.pop() else {
                        return Err(syntax(rt, &p));
                    };
                    v = Value::object(rt.new_array(items));
                }
                Some(Frame::Object(o, key)) => {
                    let o = *o;
                    if let Some(k) = key.take() {
                        rt.create_data_property(o, k, v)?;
                    }
                    p.ws();
                    if p.eat(b',') {
                        p.ws();
                        if !p.eat(b'"') {
                            return Err(syntax(rt, &p));
                        }
                        let Some(k) = p.string() else {
                            return Err(syntax(rt, &p));
                        };
                        p.ws();
                        if !p.eat(b':') {
                            return Err(syntax(rt, &p));
                        }
                        let key = rt.key_from_units(&k);
                        if let Some(Frame::Object(_, slot)) = stack.last_mut() {
                            *slot = Some(key);
                        }
                        continue 'value;
                    }
                    if !p.eat(b'}') {
                        return Err(syntax(rt, &p));
                    }
                    stack.pop();
                    v = Value::object(o);
                }
            }
        }
    }
    p.ws();
    if p.i != p.s.len() {
        return Err(syntax(rt, &p));
    }
    Ok(result)
}

fn parse(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let t = rt.arg(ci, 0);
    let s = rt.to_units(t)?;
    let v = parse_text(rt, &s)?;
    let reviver = rt.arg(ci, 1);
    if !rt.is_callable(reviver) {
        return Ok(v);
    }
    let root = rt.new_object();
    rt.root(Value::object(root));
    let ek = PropKey::Str(rt.names.empty);
    rt.create_data_property(root, ek, v)?;
    internalize(rt, root, ek, reviver, 0)
}

fn internalize(
    rt: &mut Runtime,
    holder: ObjRef,
    key: PropKey,
    reviver: Value,
    depth: usize,
) -> JsResult<Value> {
    if depth > MAX_DEPTH {
        return Err(rt.range_error("JSON nesting too deep"));
    }
    rt.check_native_tick()?;
    let val = rt.get(holder, key)?;
    rt.root(val);
    if let Some(o) = val.as_object() {
        if rt.is_array_deep(val)? {
            let len = rt.length_of(o)?;
            let mut i = 0.0;
            while i < len {
                let k = rt.index_key(i);
                let nv = internalize(rt, o, k, reviver, depth + 1)?;
                if nv.is_undefined() {
                    rt.delete(o, k)?;
                } else {
                    rt.create_data_property(o, k, nv)?;
                }
                i += 1.0;
            }
        } else {
            let keys = super::object::enumerable_own(rt, o, 0)?;
            for kv in keys {
                let k = rt.to_property_key(kv)?;
                let nv = internalize(rt, o, k, reviver, depth + 1)?;
                if nv.is_undefined() {
                    rt.delete(o, k)?;
                } else {
                    rt.create_data_property(o, k, nv)?;
                }
            }
        }
    }
    let kv = rt.key_to_value(key);
    rt.call(reviver, Value::object(holder), &[kv, val])
}

// ---------------------------------------------------------------- stringify

struct Ser {
    replacer: Value,
    allow: Option<Vec<PropKey>>,
    gap: Vec<u16>,
    indent: Vec<u16>,
    stack: Vec<ObjRef>,
    out: Vec<u16>,
}

impl Runtime {
    /// `IsArray` (no proxies yet, so the plain check).
    fn is_array_deep(&mut self, v: Value) -> JsResult<bool> {
        Ok(self.is_array(v))
    }
}

fn stringify(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let value = rt.arg(ci, 0);
    let rep = rt.arg(ci, 1);
    let mut space = rt.arg(ci, 2);
    let mut ser = Ser {
        replacer: Value::UNDEFINED,
        allow: None,
        gap: Vec::new(),
        indent: Vec::new(),
        stack: Vec::new(),
        out: Vec::new(),
    };
    if let Some(ro) = rep.as_object() {
        if rt.is_callable(rep) {
            ser.replacer = rep;
        } else if rt.is_array(rep) {
            let len = rt.length_of(ro)?;
            let mut list: Vec<PropKey> = Vec::new();
            let mut i = 0.0;
            while i < len {
                let k = rt.index_key(i);
                let v = rt.get(ro, k)?;
                let item = match v.kind() {
                    Kind::String(_) | Kind::Number(_) => Some(v),
                    Kind::Object(o) => match rt.heap.obj(o).map(|x| &x.class) {
                        Some(ObjClass::String(_) | ObjClass::Number(_)) => Some(v),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(item) = item {
                    let s = rt.to_string(item)?;
                    let key = rt.str_key(s);
                    if !list.contains(&key) {
                        list.push(key);
                    }
                }
                i += 1.0;
                rt.check_native_tick()?;
            }
            ser.allow = Some(list);
        }
    }
    if let Some(so) = space.as_object() {
        match rt.heap.obj(so).map(|x| &x.class) {
            Some(ObjClass::Number(_)) => space = Value::number(rt.to_number(space)?),
            Some(ObjClass::String(_)) => space = Value::string(rt.to_string(space)?),
            _ => {}
        }
    }
    if let Some(n) = space.as_number() {
        let n = crate::vm::ops::integer_or_infinity(n).clamp(0.0, 10.0) as usize;
        ser.gap = vec![0x20; n];
    } else if let Some(s) = space.as_string() {
        let u = rt.heap.str_units(s);
        ser.gap = u.get(..u.len().min(10)).unwrap_or(&[]).to_vec();
    }
    let wrapper = rt.new_object();
    rt.root(Value::object(wrapper));
    let ek = PropKey::Str(rt.names.empty);
    rt.create_data_property(wrapper, ek, value)?;
    if serialize_property(rt, &mut ser, ek, wrapper)? {
        let out = std::mem::take(&mut ser.out);
        Ok(Value::string(rt.new_string_units(out)))
    } else {
        Ok(Value::UNDEFINED)
    }
}

/// `SerializeJSONProperty`; returns false for "undefined" (nothing written).
fn serialize_property(
    rt: &mut Runtime,
    ser: &mut Ser,
    key: PropKey,
    holder: ObjRef,
) -> JsResult<bool> {
    rt.check_native_tick()?;
    let mut value = rt.get(holder, key)?;
    rt.root(value);
    if value.is_object() || value.as_bigint().is_some() {
        let tk = PropKey::Str(rt.names.to_json);
        let to_json = rt.get_v(value, tk)?;
        if rt.is_callable(to_json) {
            let kv = rt.key_to_value(key);
            value = rt.call(to_json, value, &[kv])?;
            rt.root(value);
        }
    }
    if !ser.replacer.is_undefined() {
        let kv = rt.key_to_value(key);
        value = rt.call(ser.replacer, Value::object(holder), &[kv, value])?;
        rt.root(value);
    }
    if let Some(o) = value.as_object() {
        let prim = match rt.heap.obj(o).map(|x| &x.class) {
            Some(ObjClass::Number(_)) => Some(Value::number(rt.to_number(value)?)),
            Some(ObjClass::String(_)) => Some(Value::string(rt.to_string(value)?)),
            Some(ObjClass::Boolean(b)) => Some(Value::bool(*b)),
            Some(ObjClass::BigInt(b)) => Some(Value::bigint(*b)),
            _ => None,
        };
        if let Some(p) = prim {
            value = p;
        }
    }
    match value.kind() {
        Kind::Null => push_str(&mut ser.out, "null"),
        Kind::Bool(true) => push_str(&mut ser.out, "true"),
        Kind::Bool(false) => push_str(&mut ser.out, "false"),
        Kind::String(s) => {
            rt.heap.flatten(s);
            quote(&mut ser.out, &rt.heap.view(s));
        }
        Kind::Number(n) => {
            if n.is_finite() {
                push_str(&mut ser.out, &number_to_string(n));
            } else {
                push_str(&mut ser.out, "null");
            }
        }
        Kind::BigInt(_) => return Err(rt.type_error("Do not know how to serialize a BigInt")),
        Kind::Object(o) if !rt.is_callable(value) => {
            if ser.stack.contains(&o) {
                return Err(rt.type_error("Converting circular structure to JSON"));
            }
            if ser.stack.len() >= MAX_DEPTH {
                return Err(rt.range_error("JSON nesting too deep"));
            }
            ser.stack.push(o);
            let stepback = ser.indent.len();
            ser.indent.extend_from_slice(&ser.gap.clone());
            let r = if rt.is_array_deep(value)? {
                serialize_array(rt, ser, o)
            } else {
                serialize_object(rt, ser, o)
            };
            ser.indent.truncate(stepback);
            ser.stack.pop();
            r?;
        }
        _ => return Ok(false),
    }
    if ser.out.len() > MAX_STRING_LEN {
        return Err(rt.range_error("Invalid string length"));
    }
    Ok(true)
}

fn newline_indent(ser: &mut Ser) {
    ser.out.push(0x0A);
    let ind = ser.indent.clone();
    ser.out.extend_from_slice(&ind);
}

fn serialize_object(rt: &mut Runtime, ser: &mut Ser, o: ObjRef) -> JsResult<()> {
    let keys: Vec<PropKey> = match &ser.allow {
        Some(list) => list.clone(),
        None => {
            let ks = super::object::enumerable_own(rt, o, 0)?;
            let mut out = Vec::with_capacity(ks.len());
            for kv in ks {
                out.push(rt.to_property_key(kv)?);
            }
            out
        }
    };
    ser.out.push(u16::from(b'{'));
    let mut any = false;
    for k in keys {
        let mark = ser.out.len();
        if any {
            ser.out.push(u16::from(b','));
        }
        if !ser.gap.is_empty() {
            newline_indent(ser);
        }
        let kv = rt.key_to_value(k);
        let ks = rt.to_string(kv)?;
        quote(&mut ser.out, &rt.heap.view(ks));
        ser.out.push(u16::from(b':'));
        if !ser.gap.is_empty() {
            ser.out.push(0x20);
        }
        if serialize_property(rt, ser, k, o)? {
            any = true;
        } else {
            ser.out.truncate(mark);
        }
    }
    if any && !ser.gap.is_empty() {
        let len = ser.indent.len() - ser.gap.len().min(ser.indent.len());
        ser.out.push(0x0A);
        let ind = ser.indent.get(..len).unwrap_or(&[]).to_vec();
        ser.out.extend_from_slice(&ind);
    }
    ser.out.push(u16::from(b'}'));
    Ok(())
}

fn serialize_array(rt: &mut Runtime, ser: &mut Ser, o: ObjRef) -> JsResult<()> {
    let len = rt.length_of(o)?;
    ser.out.push(u16::from(b'['));
    let mut i = 0.0;
    while i < len {
        if i > 0.0 {
            ser.out.push(u16::from(b','));
        }
        if !ser.gap.is_empty() {
            newline_indent(ser);
        }
        let k = rt.index_key(i);
        if !serialize_property(rt, ser, k, o)? {
            push_str(&mut ser.out, "null");
        }
        i += 1.0;
    }
    if len > 0.0 && !ser.gap.is_empty() {
        let l = ser.indent.len() - ser.gap.len().min(ser.indent.len());
        ser.out.push(0x0A);
        let ind = ser.indent.get(..l).unwrap_or(&[]).to_vec();
        ser.out.extend_from_slice(&ind);
    }
    ser.out.push(u16::from(b']'));
    Ok(())
}

fn push_str(out: &mut Vec<u16>, s: &str) {
    out.extend(s.encode_utf16());
}

/// `QuoteJSONString` (well-formed: lone surrogates are escaped).
fn quote(out: &mut Vec<u16>, s: &StrView<'_>) {
    out.push(0x22);
    let mut i = 0;
    while let Some(c) = s.unit_at(i) {
        match c {
            0x08 => push_str(out, "\\b"),
            0x09 => push_str(out, "\\t"),
            0x0A => push_str(out, "\\n"),
            0x0C => push_str(out, "\\f"),
            0x0D => push_str(out, "\\r"),
            0x22 => push_str(out, "\\\""),
            0x5C => push_str(out, "\\\\"),
            c if c < 0x20 => push_str(out, &format!("\\u{c:04x}")),
            0xD800..=0xDBFF => {
                if let Some(d) = s.unit_at(i + 1) {
                    if (0xDC00..=0xDFFF).contains(&d) {
                        out.push(c);
                        out.push(d);
                        i += 2;
                        continue;
                    }
                }
                push_str(out, &format!("\\u{c:04x}"));
            }
            0xDC00..=0xDFFF => push_str(out, &format!("\\u{c:04x}")),
            c => out.push(c),
        }
        i += 1;
    }
    out.push(0x22);
}
