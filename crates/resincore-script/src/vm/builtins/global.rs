//! Global object value properties and functions: `globalThis`, `NaN`, `Infinity`,
//! `undefined`, `eval`, `isNaN`, `isFinite`, `parseInt`, `parseFloat` and the URI functions.

use crate::vm::heap::WC;
use crate::vm::interp::CallInfo;
use crate::vm::ops::ErrorType;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::Value;

pub(crate) fn init(rt: &mut Runtime) {
    let g = rt.intr.global;
    rt.put_str(g, "globalThis", Value::object(g), WC);
    rt.put_str(g, "NaN", Value::number(f64::NAN), 0);
    rt.put_str(g, "Infinity", Value::number(f64::INFINITY), 0);
    rt.put_str(g, "undefined", Value::UNDEFINED, 0);
    let e = rt.native_fn("eval", 1, eval, false);
    rt.intr.eval_fn = e;
    rt.put_str(g, "eval", Value::object(e), WC);
    rt.define_method(g, "isNaN", 1, is_nan);
    rt.define_method(g, "isFinite", 1, is_finite);
    // Number.parseInt / parseFloat must be the same function objects as the globals.
    let nk = rt.key("Number");
    if let Some(num) = rt.get_raw_data(g, nk).and_then(Value::as_object) {
        for name in ["parseInt", "parseFloat"] {
            let k = rt.key(name);
            if let Some(f) = rt.get_raw_data(num, k) {
                rt.put(g, k, f, WC);
            }
        }
    }
    rt.define_method(g, "decodeURI", 1, decode_uri);
    rt.define_method(g, "decodeURIComponent", 1, decode_uri_component);
    rt.define_method(g, "encodeURI", 1, encode_uri);
    rt.define_method(g, "encodeURIComponent", 1, encode_uri_component);
    rt.define_method(g, "escape", 1, escape);
    rt.define_method(g, "unescape", 1, unescape);
}

fn eval(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let src = rt.arg(ci, 0);
    rt.indirect_eval(src)
}

fn is_nan(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(rt.to_number(v)?.is_nan()))
}

fn is_finite(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(rt.to_number(v)?.is_finite()))
}

const URI_MARK: &str = "-_.!~*'()";

fn unescaped_set(c: u16, extra: &str) -> bool {
    let Some(ch) = char::from_u32(c as u32) else {
        return false;
    };
    ch.is_ascii_alphanumeric() || URI_MARK.contains(ch) || extra.contains(ch)
}

fn uri_error(rt: &mut Runtime) -> crate::vm::runtime::Abrupt {
    rt.throw(ErrorType::Uri, "URI malformed")
}

fn encode(rt: &mut Runtime, ci: &CallInfo, extra: &str) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    let mut out: Vec<u16> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if unescaped_set(c, extra) {
            out.push(c);
            i += 1;
            continue;
        }
        let cp = match c {
            0xDC00..=0xDFFF => return Err(uri_error(rt)),
            0xD800..=0xDBFF => match s.get(i + 1) {
                Some(&d) if (0xDC00..=0xDFFF).contains(&d) => {
                    i += 1;
                    0x10000 + (((c as u32) - 0xD800) << 10) + ((d as u32) - 0xDC00)
                }
                _ => return Err(uri_error(rt)),
            },
            c => c as u32,
        };
        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        for b in ch.encode_utf8(&mut buf).bytes() {
            out.extend(format!("%{b:02X}").encode_utf16());
        }
        i += 1;
        if out.len() > crate::vm::ops::MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn hex_byte(s: &[u16], i: usize) -> Option<u8> {
    if s.get(i) != Some(&0x25) {
        return None;
    }
    let h = char::from_u32(*s.get(i + 1)? as u32)?.to_digit(16)?;
    let l = char::from_u32(*s.get(i + 2)? as u32)?.to_digit(16)?;
    Some((h * 16 + l) as u8)
}

fn decode(rt: &mut Runtime, ci: &CallInfo, reserved: &str) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    let mut out: Vec<u16> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != 0x25 {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let Some(b) = hex_byte(&s, i) else {
            return Err(uri_error(rt));
        };
        if b < 0x80 {
            let ch = b as char;
            if reserved.contains(ch) {
                out.extend_from_slice(s.get(i..i + 3).unwrap_or(&[]));
            } else {
                out.push(u16::from(b));
            }
            i += 3;
            continue;
        }
        let n = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return Err(uri_error(rt)),
        };
        let mut bytes = vec![b];
        for k in 1..n {
            match hex_byte(&s, i + 3 * k) {
                Some(c) if c & 0xC0 == 0x80 => bytes.push(c),
                _ => return Err(uri_error(rt)),
            }
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Err(uri_error(rt));
        };
        out.extend(text.encode_utf16());
        i += 3 * n;
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn encode_uri(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    encode(rt, ci, ";/?:@&=+$,#")
}

fn encode_uri_component(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    encode(rt, ci, "")
}

fn decode_uri(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    decode(rt, ci, ";/?:@&=+$,#")
}

fn decode_uri_component(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    decode(rt, ci, "")
}

fn escape(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    let mut out = Vec::with_capacity(s.len());
    for c in s {
        let keep = char::from_u32(c as u32)
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || "@*_+-./".contains(ch));
        if keep {
            out.push(c);
        } else if c < 256 {
            out.extend(format!("%{c:02X}").encode_utf16());
        } else {
            out.extend(format!("%u{c:04X}").encode_utf16());
        }
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn unescape(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    let hex = |i: usize, n: usize| -> Option<u16> {
        let mut v = 0u16;
        for k in 0..n {
            v = v * 16 + char::from_u32(*s.get(i + k)? as u32)?.to_digit(16)? as u16;
        }
        Some(v)
    };
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == 0x25 {
            if s.get(i + 1) == Some(&0x75) {
                if let Some(v) = hex(i + 2, 4) {
                    out.push(v);
                    i += 6;
                    continue;
                }
            } else if let Some(v) = hex(i + 1, 2) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    Ok(Value::string(rt.new_string_units(out)))
}
