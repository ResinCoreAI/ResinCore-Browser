//! `String` and `String.prototype` (UTF-16 code units throughout).

use crate::vm::heap::{ObjClass, PropKey};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::numconv::{is_js_space, trim_js};
use crate::vm::ops::MAX_STRING_LEN;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, StrRef, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let sp = rt.intr.string_proto;
    let c = rt.make_ctor("String", 1, string_ctor, sp);
    rt.set_global_prop("String", Value::object(c));
    rt.define_method(c, "fromCharCode", 1, from_char_code);
    rt.define_method(c, "fromCodePoint", 1, from_code_point);
    rt.define_method(c, "raw", 1, raw);
    let methods: [(&str, u32, NativeFn); 33] = [
        ("charAt", 1, char_at),
        ("charCodeAt", 1, char_code_at),
        ("codePointAt", 1, code_point_at),
        ("concat", 1, concat),
        ("endsWith", 1, ends_with),
        ("includes", 1, includes),
        ("indexOf", 1, index_of),
        ("lastIndexOf", 1, last_index_of),
        ("localeCompare", 1, locale_compare),
        ("match", 1, string_match),
        ("matchAll", 1, string_match_all),
        ("normalize", 0, normalize),
        ("padEnd", 1, pad_end),
        ("padStart", 1, pad_start),
        ("repeat", 1, repeat),
        ("replace", 2, replace),
        ("replaceAll", 2, replace_all),
        ("search", 1, string_search),
        ("slice", 2, slice),
        ("split", 2, split),
        ("startsWith", 1, starts_with),
        ("substr", 2, substr),
        ("substring", 2, substring),
        ("toLocaleLowerCase", 0, to_lower),
        ("toLocaleUpperCase", 0, to_upper),
        ("toLowerCase", 0, to_lower),
        ("toString", 0, value_of),
        ("toUpperCase", 0, to_upper),
        ("trim", 0, trim),
        ("trimEnd", 0, trim_end),
        ("trimStart", 0, trim_start),
        ("valueOf", 0, value_of),
        ("at", 1, at),
    ];
    for (name, len, f) in methods {
        rt.define_method(sp, name, len, f);
    }
    // Annex B HTML methods.
    let html: [(&str, u32, NativeFn); 13] = [
        ("anchor", 1, html_anchor),
        ("big", 0, html_big),
        ("blink", 0, html_blink),
        ("bold", 0, html_bold),
        ("fixed", 0, html_fixed),
        ("fontcolor", 1, html_fontcolor),
        ("fontsize", 1, html_fontsize),
        ("italics", 0, html_italics),
        ("link", 1, html_link),
        ("small", 0, html_small),
        ("strike", 0, html_strike),
        ("sub", 0, html_sub),
        ("sup", 0, html_sup),
    ];
    for (name, len, f) in html {
        rt.define_method(sp, name, len, f);
    }
    // Annex B aliases.
    let ts = rt.key("trimStart");
    let te = rt.key("trimEnd");
    if let (Ok(a), Ok(b)) = (rt.get(sp, ts), rt.get(sp, te)) {
        rt.put_str(sp, "trimLeft", a, crate::vm::heap::WC);
        rt.put_str(sp, "trimRight", b, crate::vm::heap::WC);
    }
    let si = rt.names.sym_iterator;
    rt.define_method_sym(sp, si, "[Symbol.iterator]", 0, iterator);
}

fn string_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = if ci.argc == 0 {
        rt.names.empty
    } else {
        let v = rt.arg(ci, 0);
        if ci.new_target.is_undefined() {
            if let Some(sym) = v.as_symbol() {
                let d = rt.display(Value::symbol(sym));
                return Ok(rt.new_str(&d));
            }
        }
        rt.to_string(v)?
    };
    if ci.new_target.is_undefined() {
        return Ok(Value::string(s));
    }
    let sp = rt.intr.string_proto;
    let p = rt.proto_from_ctor(ci.new_target, sp)?;
    Ok(Value::object(rt.alloc_obj(Some(p), ObjClass::String(s))))
}

/// `this` as UTF-16 (RequireObjectCoercible + ToString).
fn this_units(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Vec<u16>> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype method called on null or undefined"));
    }
    rt.to_units(ci.this)
}

/// `this` as a (rooted, flat) string (RequireObjectCoercible + ToString).
fn this_str(rt: &mut Runtime, ci: &CallInfo) -> JsResult<StrRef> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype method called on null or undefined"));
    }
    let s = rt.to_string(ci.this)?;
    rt.root(Value::string(s));
    Ok(s)
}

/// Units `a..b` of `s` as a string value (one-unit strings are interned).
fn sub_value(rt: &mut Runtime, s: StrRef, a: usize, b: usize) -> Value {
    if b <= a {
        return Value::string(rt.names.empty);
    }
    if b - a == 1 {
        let u = rt.heap.unit_at(s, a).unwrap_or(0);
        return Value::string(rt.heap.intern(&[u]));
    }
    Value::string(rt.substring_of(s, a, b))
}

fn units_value(rt: &mut Runtime, u: Vec<u16>) -> Value {
    if u.len() <= 1 {
        return Value::string(rt.heap.intern(&u));
    }
    Value::string(rt.new_string_units(u))
}

fn from_char_code(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut out = Vec::with_capacity(ci.argc);
    for i in 0..ci.argc {
        let v = rt.arg(ci, i);
        out.push(rt.to_uint32(v)? as u16);
    }
    Ok(units_value(rt, out))
}

fn from_code_point(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut out = Vec::with_capacity(ci.argc);
    for i in 0..ci.argc {
        let v = rt.arg(ci, i);
        let n = rt.to_number(v)?;
        if n.fract() != 0.0 || !(0.0..=1_114_111.0).contains(&n) {
            return Err(rt.range_error("Invalid code point"));
        }
        push_code_point(&mut out, n as u32);
    }
    Ok(units_value(rt, out))
}

fn push_code_point(out: &mut Vec<u16>, cp: u32) {
    if cp < 0x10000 {
        out.push(cp as u16);
    } else {
        let c = cp - 0x10000;
        out.push(0xD800 + (c >> 10) as u16);
        out.push(0xDC00 + (c & 0x3FF) as u16);
    }
}

fn raw(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let c = rt.arg(ci, 0);
    let cooked = rt.to_object(c)?;
    let rk = PropKey::Str(rt.names.raw);
    let r = rt.get(cooked, rk)?;
    let raw = rt.to_object(r)?;
    let len = rt.length_of(raw)?;
    let mut out = Vec::new();
    let mut i = 0.0;
    while i < len {
        let key = rt.index_key(i);
        let seg = rt.get(raw, key)?;
        let u = rt.to_units(seg)?;
        out.extend_from_slice(&u);
        if i + 1.0 < len && (i as usize + 1) < ci.argc {
            let sub = rt.arg(ci, i as usize + 1);
            let u = rt.to_units(sub)?;
            out.extend_from_slice(&u);
        }
        if out.len() > MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
        i += 1.0;
        rt.check_native_tick()?;
    }
    Ok(units_value(rt, out))
}

fn char_at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let p = rt.arg_int(ci, 0, 0.0)?;
    if p < 0.0 || p >= rt.heap.str_len(s) as f64 {
        return Ok(Value::string(rt.names.empty));
    }
    let u = rt.heap.unit_at(s, p as usize).unwrap_or(0);
    Ok(Value::string(rt.heap.intern(&[u])))
}

fn char_code_at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let p = rt.arg_int(ci, 0, 0.0)?;
    if p < 0.0 || p >= rt.heap.str_len(s) as f64 {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::number(
        rt.heap.unit_at(s, p as usize).unwrap_or(0) as f64
    ))
}

fn code_point_at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let p = rt.arg_int(ci, 0, 0.0)?;
    if p < 0.0 || p >= rt.heap.str_len(s) as f64 {
        return Ok(Value::UNDEFINED);
    }
    let i = p as usize;
    let a = rt.heap.unit_at(s, i).unwrap_or(0);
    if (0xD800..0xDC00).contains(&a) {
        if let Some(b) = rt.heap.unit_at(s, i + 1) {
            if (0xDC00..0xE000).contains(&b) {
                let cp = 0x10000 + (((a as u32) - 0xD800) << 10) + ((b as u32) - 0xDC00);
                return Ok(Value::number(cp as f64));
            }
        }
    }
    Ok(Value::number(a as f64))
}

fn concat(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype method called on null or undefined"));
    }
    let mut s = rt.to_string_lazy(ci.this)?;
    rt.root(Value::string(s));
    for i in 0..ci.argc {
        let v = rt.arg(ci, i);
        let u = rt.to_string_lazy(v)?;
        rt.root(Value::string(u));
        s = rt.concat(s, u)?;
    }
    Ok(Value::string(s))
}

fn is_regexp(rt: &mut Runtime, v: Value) -> JsResult<bool> {
    super::regexp::is_regexp(rt, v)
}

fn search_arg(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Vec<u16>> {
    let v = rt.arg(ci, 0);
    if is_regexp(rt, v)? {
        return Err(rt.type_error("First argument must not be a regular expression"));
    }
    rt.to_units(v)
}

fn find(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return if from <= hay.len() { Some(from) } else { None };
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay.get(i..i + needle.len()) == Some(needle))
}

fn ends_with(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let n = search_arg(rt, ci)?;
    let len = s.len() as f64;
    let end = rt.arg_int(ci, 1, len)?.clamp(0.0, len) as usize;
    if n.len() > end {
        return Ok(Value::FALSE);
    }
    Ok(Value::bool(s.get(end - n.len()..end) == Some(&n[..])))
}

fn starts_with(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let n = search_arg(rt, ci)?;
    let len = s.len() as f64;
    let start = rt.arg_int(ci, 1, 0.0)?.clamp(0.0, len) as usize;
    Ok(Value::bool(s.get(start..start + n.len()) == Some(&n[..])))
}

fn includes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let v = rt.arg(ci, 0);
    if is_regexp(rt, v)? {
        return Err(rt.type_error("First argument must not be a regular expression"));
    }
    let n = rt.to_string(v)?;
    rt.root(Value::string(n));
    let len = rt.heap.str_len(s) as f64;
    let start = rt.arg_int(ci, 1, 0.0)?.clamp(0.0, len) as usize;
    rt.heap.flatten(s);
    rt.heap.flatten(n);
    let found = rt.heap.view(s).find(&rt.heap.view(n), start).is_some();
    Ok(Value::bool(found))
}

fn index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let nv = rt.arg(ci, 0);
    let n = rt.to_string(nv)?;
    rt.root(Value::string(n));
    let len = rt.heap.str_len(s) as f64;
    let start = rt.arg_int(ci, 1, 0.0)?.clamp(0.0, len) as usize;
    rt.heap.flatten(s);
    rt.heap.flatten(n);
    let found = rt.heap.view(s).find(&rt.heap.view(n), start);
    Ok(Value::number(match found {
        Some(i) => i as f64,
        None => -1.0,
    }))
}

fn last_index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let nv = rt.arg(ci, 0);
    let n = rt.to_string(nv)?;
    rt.root(Value::string(n));
    let pv = rt.arg(ci, 1);
    let num = rt.to_number(pv)?;
    let len = rt.heap.str_len(s) as f64;
    let pos = if num.is_nan() {
        f64::INFINITY
    } else {
        crate::vm::ops::integer_or_infinity(num)
    };
    let start = pos.clamp(0.0, len) as usize;
    rt.heap.flatten(s);
    rt.heap.flatten(n);
    let found = rt.heap.view(s).rfind(&rt.heap.view(n), start);
    Ok(Value::number(match found {
        Some(i) => i as f64,
        None => -1.0,
    }))
}

fn locale_compare(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let ov = rt.arg(ci, 0);
    let o = rt.to_units(ov)?;
    let a = String::from_utf16_lossy(&s);
    let b = String::from_utf16_lossy(&o);
    Ok(Value::number(match a.cmp(&b) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    }))
}

/// `String.prototype.match`/`search`: delegate to `@@match`/`@@search` of the argument, or
/// of a new RegExp made from it.
fn regexp_method(
    rt: &mut Runtime,
    ci: &CallInfo,
    sym: crate::vm::value::SymRef,
    what: &str,
) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error(&format!(
            "String.prototype.{what} called on null or undefined"
        )));
    }
    let r = rt.arg(ci, 0);
    let key = PropKey::Sym(sym);
    if r.is_object() {
        let m = rt.get_method(r, key)?;
        if !m.is_undefined() {
            return rt.call(m, r, &[ci.this]);
        }
    }
    let s = rt.to_string(ci.this)?;
    let sv = rt.root(Value::string(s));
    let rx = super::regexp::create_regexp(rt, r, Value::UNDEFINED)?;
    let f = rt.get_method(rx, key)?;
    rt.call(f, rx, &[sv])
}

fn string_match(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let sym = rt.names.sym_match;
    regexp_method(rt, ci, sym, "match")
}

fn string_search(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let sym = rt.names.sym_search;
    regexp_method(rt, ci, sym, "search")
}

fn string_match_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype.matchAll called on null or undefined"));
    }
    let r = rt.arg(ci, 0);
    let key = PropKey::Sym(rt.names.sym_match_all);
    if r.is_object() {
        if is_regexp(rt, r)? {
            let fk = rt.key("flags");
            let flags = match r.as_object() {
                Some(o) => rt.get(o, fk)?,
                None => Value::UNDEFINED,
            };
            if flags.is_nullish() {
                return Err(rt.type_error("RegExp flags is null or undefined"));
            }
            let f = rt.to_units(flags)?;
            if !f.contains(&u16::from(b'g')) {
                return Err(rt.type_error("matchAll must be called with a global RegExp"));
            }
        }
        let m = rt.get_method(r, key)?;
        if !m.is_undefined() {
            return rt.call(m, r, &[ci.this]);
        }
    }
    let s = rt.to_string(ci.this)?;
    let sv = rt.root(Value::string(s));
    let g = rt.new_str("g");
    let rx = super::regexp::create_regexp(rt, r, g)?;
    let f = rt.get_method(rx, key)?;
    rt.call(f, rx, &[sv])
}

fn normalize(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let f = rt.arg(ci, 0);
    if !f.is_undefined() {
        let form = rt.to_units(f)?;
        let form = String::from_utf16_lossy(&form);
        if !matches!(form.as_str(), "NFC" | "NFD" | "NFKC" | "NFKD") {
            return Err(
                rt.range_error("The normalization form should be one of NFC, NFD, NFKC, NFKD.")
            );
        }
    }
    // Unicode normalisation tables are not in the engine yet: return the string as is.
    Ok(units_value(rt, s))
}

fn pad(rt: &mut Runtime, ci: &CallInfo, at_start: bool) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let ml = rt.arg(ci, 0);
    let max = rt.to_length(ml)?;
    if max <= s.len() as f64 {
        return Ok(units_value(rt, s));
    }
    let fv = rt.arg(ci, 1);
    let filler: Vec<u16> = if fv.is_undefined() {
        vec![u16::from(b' ')]
    } else {
        rt.to_units(fv)?
    };
    if filler.is_empty() {
        return Ok(units_value(rt, s));
    }
    if max > MAX_STRING_LEN as f64 {
        return Err(rt.range_error("Invalid string length"));
    }
    let fill_len = max as usize - s.len();
    let mut fill = Vec::with_capacity(fill_len);
    while fill.len() < fill_len {
        let take = (fill_len - fill.len()).min(filler.len());
        fill.extend_from_slice(filler.get(..take).unwrap_or(&[]));
    }
    let out = if at_start {
        let mut f = fill;
        f.extend_from_slice(&s);
        f
    } else {
        let mut v = s;
        v.extend_from_slice(&fill);
        v
    };
    Ok(units_value(rt, out))
}

fn pad_start(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    pad(rt, ci, true)
}

fn pad_end(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    pad(rt, ci, false)
}

fn repeat(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let n = rt.arg_int(ci, 0, 0.0)?;
    if n < 0.0 || n == f64::INFINITY {
        return Err(rt.range_error("Invalid count value"));
    }
    if s.is_empty() || n == 0.0 {
        return Ok(Value::string(rt.names.empty));
    }
    if s.len() as f64 * n > MAX_STRING_LEN as f64 {
        return Err(rt.range_error("Invalid string length"));
    }
    let out = s.repeat(n as usize);
    Ok(units_value(rt, out))
}

/// `GetSubstitution` for string patterns.
fn substitution(matched: &[u16], s: &[u16], pos: usize, replacement: &[u16]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut i = 0;
    let tail = pos + matched.len();
    while i < replacement.len() {
        let c = replacement[i];
        if c == u16::from(b'$') && i + 1 < replacement.len() {
            let n = replacement[i + 1];
            match n {
                0x24 => {
                    out.push(0x24);
                    i += 2;
                    continue;
                }
                0x26 => {
                    out.extend_from_slice(matched);
                    i += 2;
                    continue;
                }
                0x60 => {
                    out.extend_from_slice(s.get(..pos).unwrap_or(&[]));
                    i += 2;
                    continue;
                }
                0x27 => {
                    out.extend_from_slice(s.get(tail..).unwrap_or(&[]));
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn replace_impl(rt: &mut Runtime, ci: &CallInfo, all: bool) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype.replace called on null or undefined"));
    }
    let sv = rt.arg(ci, 0);
    let rv = rt.arg(ci, 1);
    if sv.is_object() {
        if all && is_regexp(rt, sv)? {
            let so = sv.as_object();
            let fk = rt.key("flags");
            let flags = match so {
                Some(o) => rt.get(o, fk)?,
                None => Value::UNDEFINED,
            };
            if flags.is_nullish() {
                return Err(rt.type_error("RegExp flags is null or undefined"));
            }
            let f = rt.to_units(flags)?;
            if !f.contains(&u16::from(b'g')) {
                return Err(rt.type_error("replaceAll must be called with a global RegExp"));
            }
        }
        let rk = PropKey::Sym(rt.names.sym_replace);
        let replacer = rt.get_method(sv, rk)?;
        if !replacer.is_undefined() {
            return rt.call(replacer, sv, &[ci.this, rv]);
        }
    }
    let s = rt.to_units(ci.this)?;
    let pat = rt.to_units(sv)?;
    let functional = rt.is_callable(rv);
    let repl_units = if functional {
        Vec::new()
    } else {
        rt.to_units(rv)?
    };
    let mut positions = Vec::new();
    let mut from = 0;
    while let Some(p) = find(&s, &pat, from) {
        positions.push(p);
        if !all {
            break;
        }
        from = p + pat.len().max(1);
        if from > s.len() {
            break;
        }
    }
    let mut out = Vec::new();
    let mut last = 0;
    for p in positions {
        out.extend_from_slice(s.get(last..p).unwrap_or(&[]));
        if functional {
            let m = units_value(rt, pat.clone());
            let whole = units_value(rt, s.clone());
            let r = rt.call(rv, Value::UNDEFINED, &[m, Value::number(p as f64), whole])?;
            let u = rt.to_units(r)?;
            out.extend_from_slice(&u);
        } else {
            out.extend(substitution(&pat, &s, p, &repl_units));
        }
        last = p + pat.len();
        if out.len() > MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
    }
    out.extend_from_slice(s.get(last..).unwrap_or(&[]));
    Ok(units_value(rt, out))
}

fn replace(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    replace_impl(rt, ci, false)
}

fn replace_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    replace_impl(rt, ci, true)
}

fn slice(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let len = rt.heap.str_len(s) as f64;
    let start = rt.arg_int(ci, 0, 0.0)?;
    let end = rt.arg_int(ci, 1, len)?;
    let from = Runtime::relative(start, len) as usize;
    let to = Runtime::relative(end, len) as usize;
    Ok(sub_value(rt, s, from, to))
}

fn substring(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let len = rt.heap.str_len(s) as f64;
    let a = rt.arg_int(ci, 0, 0.0)?.clamp(0.0, len) as usize;
    let b = rt.arg_int(ci, 1, len)?.clamp(0.0, len) as usize;
    let (from, to) = (a.min(b), a.max(b));
    Ok(sub_value(rt, s, from, to))
}

fn substr(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let len = rt.heap.str_len(s) as f64;
    let start = rt.arg_int(ci, 0, 0.0)?;
    let from = Runtime::relative(start, len);
    let l = rt.arg_int(ci, 1, f64::INFINITY)?;
    let count = l.clamp(0.0, len - from);
    if count <= 0.0 {
        return Ok(Value::string(rt.names.empty));
    }
    let f = from as usize;
    Ok(sub_value(rt, s, f, f + count as usize))
}

fn split(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype.split called on null or undefined"));
    }
    let sep = rt.arg(ci, 0);
    let lim = rt.arg(ci, 1);
    if sep.is_object() {
        let sk = PropKey::Sym(rt.names.sym_split);
        let splitter = rt.get_method(sep, sk)?;
        if !splitter.is_undefined() {
            return rt.call(splitter, sep, &[ci.this, lim]);
        }
    }
    let s = rt.to_units(ci.this)?;
    let limit = if lim.is_undefined() {
        u32::MAX
    } else {
        rt.to_uint32(lim)?
    };
    let r = rt.to_units(sep)?;
    if limit == 0 {
        return Ok(Value::object(rt.new_array(Vec::new())));
    }
    if sep.is_undefined() {
        let v = units_value(rt, s);
        return Ok(Value::object(rt.new_array(vec![v])));
    }
    let mut parts: Vec<Value> = Vec::new();
    if s.is_empty() {
        if !r.is_empty() {
            let v = units_value(rt, s);
            parts.push(v);
        }
        return Ok(Value::object(rt.new_array(parts)));
    }
    if r.is_empty() {
        for &u in s.iter().take(limit as usize) {
            parts.push(Value::string(rt.heap.intern(&[u])));
        }
        for &p in &parts {
            rt.root(p);
        }
        return Ok(Value::object(rt.new_array(parts)));
    }
    let mut last = 0;
    let mut from = 0;
    while let Some(p) = find(&s, &r, from) {
        let piece = s.get(last..p).map(<[u16]>::to_vec).unwrap_or_default();
        let v = units_value(rt, piece);
        rt.root(v);
        parts.push(v);
        if parts.len() as u32 >= limit {
            return Ok(Value::object(rt.new_array(parts)));
        }
        last = p + r.len();
        from = last;
        rt.check_native_tick()?;
    }
    let piece = s.get(last..).map(<[u16]>::to_vec).unwrap_or_default();
    let v = units_value(rt, piece);
    parts.push(v);
    Ok(Value::object(rt.new_array(parts)))
}

fn map_case(s: &[u16], upper: bool) -> Vec<u16> {
    let text = String::from_utf16_lossy(s);
    // Lone surrogates must survive; map only when the text round-trips.
    let round_trip: Vec<u16> = text.encode_utf16().collect();
    if round_trip != s {
        return s
            .iter()
            .map(|&u| {
                if u < 128 {
                    let c = u as u8;
                    (if upper {
                        c.to_ascii_uppercase()
                    } else {
                        c.to_ascii_lowercase()
                    }) as u16
                } else {
                    u
                }
            })
            .collect();
    }
    let mapped = if upper {
        text.to_uppercase()
    } else {
        text.to_lowercase()
    };
    mapped.encode_utf16().collect()
}

fn to_lower(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let out = map_case(&s, false);
    Ok(units_value(rt, out))
}

fn to_upper(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let out = map_case(&s, true);
    Ok(units_value(rt, out))
}

fn trim(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let out = trim_js(&s).to_vec();
    Ok(units_value(rt, out))
}

fn trim_start(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let i = s.iter().position(|&c| !is_js_space(c)).unwrap_or(s.len());
    let out = s.get(i..).map(<[u16]>::to_vec).unwrap_or_default();
    Ok(units_value(rt, out))
}

fn trim_end(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_units(rt, ci)?;
    let i = s
        .iter()
        .rposition(|&c| !is_js_space(c))
        .map_or(0, |i| i + 1);
    let out = s.get(..i).map(<[u16]>::to_vec).unwrap_or_default();
    Ok(units_value(rt, out))
}

fn this_string_value(rt: &mut Runtime, v: Value) -> JsResult<Value> {
    match v.kind() {
        Kind::String(_) => Ok(v),
        Kind::Object(o) => match rt.heap.obj(o).map(|x| &x.class) {
            Some(ObjClass::String(s)) => Ok(Value::string(*s)),
            _ => Err(rt.type_error("String.prototype.valueOf requires that 'this' be a String")),
        },
        _ => Err(rt.type_error("String.prototype.valueOf requires that 'this' be a String")),
    }
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    this_string_value(rt, ci.this)
}

fn at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let s = this_str(rt, ci)?;
    let len = rt.heap.str_len(s) as f64;
    let rel = rt.arg_int(ci, 0, 0.0)?;
    let k = if rel >= 0.0 { rel } else { len + rel };
    if k < 0.0 || k >= len {
        return Ok(Value::UNDEFINED);
    }
    let u = rt.heap.unit_at(s, k as usize).unwrap_or(0);
    Ok(Value::string(rt.heap.intern(&[u])))
}

fn iterator(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype[Symbol.iterator] called on null or undefined"));
    }
    let s = rt.to_string(ci.this)?;
    let p = rt.intr.string_iter_proto;
    let o = rt.alloc_obj(
        Some(p),
        ObjClass::StringIter {
            s,
            pos: 0,
            done: false,
        },
    );
    Ok(Value::object(o))
}

/// Annex B `CreateHTML`.
fn create_html(rt: &mut Runtime, ci: &CallInfo, tag: &str, attr: &str) -> JsResult<Value> {
    if ci.this.is_nullish() {
        return Err(rt.type_error("String.prototype HTML method called on null or undefined"));
    }
    let s = rt.to_units(ci.this)?;
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + 2 * tag.len() + 5);
    out.push(u16::from(b'<'));
    out.extend(tag.encode_utf16());
    if !attr.is_empty() {
        let v = rt.arg(ci, 0);
        let v = rt.to_units(v)?;
        out.push(u16::from(b' '));
        out.extend(attr.encode_utf16());
        out.extend("=\"".encode_utf16());
        for u in v {
            if u == u16::from(b'"') {
                out.extend("&quot;".encode_utf16());
            } else {
                out.push(u);
            }
        }
        out.push(u16::from(b'"'));
    }
    out.push(u16::from(b'>'));
    out.extend_from_slice(&s);
    out.extend("</".encode_utf16());
    out.extend(tag.encode_utf16());
    out.push(u16::from(b'>'));
    if out.len() > MAX_STRING_LEN {
        return Err(rt.range_error("Invalid string length"));
    }
    Ok(units_value(rt, out))
}

fn html_anchor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "a", "name")
}
fn html_big(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "big", "")
}
fn html_blink(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "blink", "")
}
fn html_bold(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "b", "")
}
fn html_fixed(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "tt", "")
}
fn html_fontcolor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "font", "color")
}
fn html_fontsize(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "font", "size")
}
fn html_italics(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "i", "")
}
fn html_link(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "a", "href")
}
fn html_small(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "small", "")
}
fn html_strike(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "strike", "")
}
fn html_sub(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "sub", "")
}
fn html_sup(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    create_html(rt, ci, "sup", "")
}
