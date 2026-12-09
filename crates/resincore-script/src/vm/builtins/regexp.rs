//! `RegExp` (ECMA-262 §22.2) on top of [`crate::regexp`]: the constructor, `exec`/`test`,
//! the flag accessors, the `@@match`/`@@matchAll`/`@@replace`/`@@search`/`@@split`
//! protocol, `%RegExpStringIteratorPrototype%`, and Annex B `compile`.

use std::rc::Rc;

use crate::regexp::{Flags, MatchError, Regex};
use crate::vm::heap::{CONFIGURABLE, ObjClass, PropKey, WEC, WRITABLE};
use crate::vm::interp::CallInfo;
use crate::vm::ops::{ErrorType, MAX_STRING_LEN};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, StrRef, Value};

/// Most compiled patterns kept in the per-runtime cache.
const CACHE_ENTRIES: usize = 512;

pub(crate) fn init(rt: &mut Runtime) {
    let rp = rt.intr.regexp_proto;
    let c = rt.make_ctor("RegExp", 2, regexp_ctor, rp);
    rt.intr.regexp_ctor = c;
    rt.set_global_prop("RegExp", Value::object(c));
    let sp = PropKey::Sym(rt.names.sym_species);
    rt.define_getter(c, sp, "[Symbol.species]", species);

    let sk = rt.key("source");
    rt.define_getter(rp, sk, "source", source);
    let fk = rt.key("flags");
    rt.define_getter(rp, fk, "flags", flags);
    let bits: [(&str, crate::vm::interp::NativeFn); 7] = [
        ("dotAll", dot_all),
        ("global", global),
        ("hasIndices", has_indices),
        ("ignoreCase", ignore_case),
        ("multiline", multiline),
        ("sticky", sticky),
        ("unicode", unicode),
    ];
    for (n, f) in bits {
        let k = rt.key(n);
        rt.define_getter(rp, k, n, f);
    }
    rt.define_method(rp, "compile", 2, compile);
    rt.define_method(rp, "exec", 1, exec);
    rt.define_method(rp, "test", 1, test);
    rt.define_method(rp, "toString", 0, to_string);
    let n = rt.names.sym_match;
    rt.define_method_sym(rp, n, "[Symbol.match]", 1, sym_match);
    let n = rt.names.sym_match_all;
    rt.define_method_sym(rp, n, "[Symbol.matchAll]", 1, sym_match_all);
    let n = rt.names.sym_replace;
    rt.define_method_sym(rp, n, "[Symbol.replace]", 2, sym_replace);
    let n = rt.names.sym_search;
    rt.define_method_sym(rp, n, "[Symbol.search]", 1, sym_search);
    let n = rt.names.sym_split;
    rt.define_method_sym(rp, n, "[Symbol.split]", 2, sym_split);

    let ip = rt.intr.iterator_proto;
    let rsip = rt.alloc_obj(Some(ip), ObjClass::Ordinary);
    rt.intr.regexp_string_iter_proto = rsip;
    rt.define_method(rsip, "next", 0, string_iter_next);
    let tag = rt.names.sym_to_string_tag;
    let t = rt.new_str("RegExp String Iterator");
    rt.put(rsip, PropKey::Sym(tag), t, CONFIGURABLE);
}

fn species(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

/// The compiled matcher for `pattern`/`flags`, or the SyntaxError.
fn compile_cached(rt: &mut Runtime, p: StrRef, f: StrRef) -> JsResult<Rc<Regex>> {
    let pu = rt.heap.str_units(p);
    let fu = rt.heap.str_units(f);
    let key = (Box::<[u16]>::from(pu), Box::<[u16]>::from(fu));
    if let Some(r) = rt.regexp_cache.get(&key) {
        return Ok(r.clone());
    }
    let Some(flags) = Flags::parse(&key.1) else {
        let fl = rt.rust_string(f);
        return Err(rt.throw(
            ErrorType::Syntax,
            &format!("Invalid regular expression flags '{fl}'"),
        ));
    };
    match Regex::new(&key.0, flags) {
        Ok(re) => {
            let re = Rc::new(re);
            if rt.regexp_cache.len() >= CACHE_ENTRIES {
                rt.regexp_cache.clear();
            }
            rt.regexp_cache.insert(key, re.clone());
            Ok(re)
        }
        Err(msg) => {
            let src = String::from_utf16_lossy(&key.0);
            Err(rt.throw(
                ErrorType::Syntax,
                &format!("Invalid regular expression: /{src}/: {msg}"),
            ))
        }
    }
}

fn to_str_or_empty(rt: &mut Runtime, v: Value) -> JsResult<StrRef> {
    if v.is_undefined() {
        Ok(rt.names.empty)
    } else {
        let s = rt.to_string(v)?;
        rt.root(Value::string(s));
        Ok(s)
    }
}

/// `RegExpAlloc` + `RegExpInitialize` with the prototype already chosen.
fn alloc_init(rt: &mut Runtime, proto: ObjRef, pattern: Value, flags: Value) -> JsResult<Value> {
    let p = to_str_or_empty(rt, pattern)?;
    let f = to_str_or_empty(rt, flags)?;
    let re = compile_cached(rt, p, f)?;
    let o = rt.alloc_obj(
        Some(proto),
        ObjClass::RegExp {
            source: p,
            flags: f,
            re,
        },
    );
    let lk = PropKey::Str(rt.names.last_index);
    rt.put(o, lk, Value::number(0.0), WRITABLE);
    Ok(Value::object(o))
}

/// `RegExpCreate` for literals, `String.prototype.match` and friends.
pub(crate) fn create_regexp(rt: &mut Runtime, pattern: Value, flags: Value) -> JsResult<Value> {
    let rp = rt.intr.regexp_proto;
    alloc_init(rt, rp, pattern, flags)
}

fn regexp_parts(rt: &Runtime, v: Value) -> Option<(StrRef, StrRef, Rc<Regex>)> {
    match &rt.heap.obj(v.as_object()?)?.class {
        ObjClass::RegExp { source, flags, re } => Some((*source, *flags, re.clone())),
        _ => None,
    }
}

/// `IsRegExp`.
pub(crate) fn is_regexp(rt: &mut Runtime, v: Value) -> JsResult<bool> {
    let Some(o) = v.as_object() else {
        return Ok(false);
    };
    let mk = PropKey::Sym(rt.names.sym_match);
    let m = rt.get(o, mk)?;
    if !m.is_undefined() {
        return Ok(rt.to_boolean(m));
    }
    Ok(regexp_parts(rt, v).is_some())
}

fn regexp_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let pattern = rt.arg(ci, 0);
    let flags = rt.arg(ci, 1);
    let pattern_is_regexp = is_regexp(rt, pattern)?;
    let new_target = if ci.new_target.is_undefined() {
        let nt = Value::object(ci.callee);
        if pattern_is_regexp && flags.is_undefined() {
            if let Some(po) = pattern.as_object() {
                let ck = PropKey::Str(rt.names.constructor);
                let pc = rt.get(po, ck)?;
                if rt.same_value(pc, nt) {
                    return Ok(pattern);
                }
            }
        }
        nt
    } else {
        ci.new_target
    };
    let (p, f) = if let Some((src, fl, _)) = regexp_parts(rt, pattern) {
        (
            Value::string(src),
            if flags.is_undefined() {
                Value::string(fl)
            } else {
                flags
            },
        )
    } else if pattern_is_regexp {
        let Some(po) = pattern.as_object() else {
            return Err(rt.type_error("not an object"));
        };
        let sk = rt.key("source");
        let p = rt.get(po, sk)?;
        let f = if flags.is_undefined() {
            let fk = rt.key("flags");
            rt.get(po, fk)?
        } else {
            flags
        };
        (p, f)
    } else {
        (pattern, flags)
    };
    let rp = rt.intr.regexp_proto;
    let proto = rt.proto_from_ctor(new_target, rp)?;
    alloc_init(rt, proto, p, f)
}

/// Annex B `RegExp.prototype.compile`.
fn compile(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci
        .this
        .as_object()
        .filter(|_| regexp_parts(rt, ci.this).is_some())
    else {
        return Err(rt.type_error("RegExp.prototype.compile called on incompatible receiver"));
    };
    let pattern = rt.arg(ci, 0);
    let flags = rt.arg(ci, 1);
    let (p, f) = if let Some((src, fl, _)) = regexp_parts(rt, pattern) {
        if !flags.is_undefined() {
            return Err(
                rt.type_error("Cannot supply flags when constructing one RegExp from another")
            );
        }
        (src, fl)
    } else {
        let p = to_str_or_empty(rt, pattern)?;
        let f = to_str_or_empty(rt, flags)?;
        (p, f)
    };
    let re = compile_cached(rt, p, f)?;
    if let Some(obj) = rt.heap.obj_mut(o) {
        obj.class = ObjClass::RegExp {
            source: p,
            flags: f,
            re,
        };
    }
    let lk = PropKey::Str(rt.names.last_index);
    rt.set(o, lk, Value::number(0.0), true)?;
    Ok(ci.this)
}

fn this_regexp(rt: &mut Runtime, ci: &CallInfo, what: &str) -> JsResult<(ObjRef, Rc<Regex>)> {
    match (ci.this.as_object(), regexp_parts(rt, ci.this)) {
        (Some(o), Some((_, _, re))) => Ok((o, re)),
        _ => Err(rt.type_error(&format!("{what} called on incompatible receiver"))),
    }
}

fn match_error(rt: &mut Runtime, e: MatchError) -> crate::vm::runtime::Abrupt {
    let msg = match e {
        MatchError::StepBudget => "regular expression took too long to match",
        MatchError::TooComplex => "regular expression is too complex to match",
    };
    rt.range_error(msg)
}

/// `RegExpBuiltinExec`.
fn builtin_exec(rt: &mut Runtime, r: ObjRef, re: &Regex, s: StrRef) -> JsResult<Value> {
    let lk = PropKey::Str(rt.names.last_index);
    let li = rt.get(r, lk)?;
    let mut last = rt.to_length(li)?;
    let f = re.flags();
    let g_or_y = f.global || f.sticky;
    if !g_or_y {
        last = 0.0;
    }
    let len = rt.heap.str_len(s);
    if last > len as f64 {
        if g_or_y {
            rt.set(r, lk, Value::number(0.0), true)?;
        }
        return Ok(Value::NULL);
    }
    let input = rt.heap.wide_units(s);
    let result = re.exec(&input, last as usize);
    let m = match result {
        Ok(Some(m)) => m,
        Ok(None) => {
            if g_or_y {
                rt.set(r, lk, Value::number(0.0), true)?;
            }
            return Ok(Value::NULL);
        }
        Err(e) => return Err(match_error(rt, e)),
    };
    let (start, end) = m.group(0).unwrap_or((0, 0));
    if g_or_y {
        rt.set(r, lk, Value::number(end as f64), true)?;
    }
    let n = re.groups() as usize;
    let mut items = Vec::with_capacity(n + 1);
    for g in 0..=n {
        let v = match m.group(g) {
            Some((a, b)) => Value::string(rt.substring_of(s, a, b)),
            None => Value::UNDEFINED,
        };
        items.push(v);
    }
    let a = rt.new_array(items.clone());
    let ik = rt.key("index");
    rt.put(a, ik, Value::number(start as f64), WEC);
    let ink = rt.key("input");
    rt.put(a, ink, Value::string(s), WEC);
    let groups = if re.names().is_empty() {
        Value::UNDEFINED
    } else {
        let g = rt.alloc_obj(None, ObjClass::Ordinary);
        for (name, idx) in re.names() {
            let k = rt.key_from_units(name);
            rt.put(g, k, items[*idx as usize], WEC);
        }
        Value::object(g)
    };
    let gk = rt.key("groups");
    rt.put(a, gk, groups, WEC);
    if f.has_indices {
        let mut pairs = Vec::with_capacity(n + 1);
        for g in 0..=n {
            let v = match m.group(g) {
                Some((x, y)) => Value::object(
                    rt.new_array(vec![Value::number(x as f64), Value::number(y as f64)]),
                ),
                None => Value::UNDEFINED,
            };
            pairs.push(v);
        }
        let ia = rt.new_array(pairs.clone());
        let igroups = if re.names().is_empty() {
            Value::UNDEFINED
        } else {
            let g = rt.alloc_obj(None, ObjClass::Ordinary);
            for (name, idx) in re.names() {
                let k = rt.key_from_units(name);
                rt.put(g, k, pairs[*idx as usize], WEC);
            }
            Value::object(g)
        };
        rt.put(ia, gk, igroups, WEC);
        let ixk = rt.key("indices");
        rt.put(a, ixk, Value::object(ia), WEC);
    }
    Ok(Value::object(a))
}

/// `RegExpExec`.
fn regexp_exec(rt: &mut Runtime, r: ObjRef, s: StrRef) -> JsResult<Value> {
    let ek = rt.key("exec");
    let f = rt.get(r, ek)?;
    if rt.is_callable(f) {
        let res = rt.call(f, Value::object(r), &[Value::string(s)])?;
        if !(res == Value::NULL || res.as_object().is_some()) {
            return Err(rt.type_error("exec result must be an object or null"));
        }
        return Ok(res);
    }
    match regexp_parts(rt, Value::object(r)) {
        Some((_, _, re)) => builtin_exec(rt, r, &re, s),
        None => Err(rt.type_error("RegExp exec method called on incompatible receiver")),
    }
}

fn exec(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, re) = this_regexp(rt, ci, "RegExp.prototype.exec")?;
    let a = rt.arg(ci, 0);
    let s = rt.to_string(a)?;
    rt.root(Value::string(s));
    builtin_exec(rt, o, &re, s)
}

fn this_object(rt: &mut Runtime, ci: &CallInfo, what: &str) -> JsResult<ObjRef> {
    ci.this
        .as_object()
        .ok_or_else(|| rt.type_error(&format!("{what} called on non-object")))
}

fn arg_string(rt: &mut Runtime, ci: &CallInfo, i: usize) -> JsResult<StrRef> {
    let a = rt.arg(ci, i);
    let s = rt.to_string(a)?;
    rt.root(Value::string(s));
    Ok(s)
}

fn test(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = this_object(rt, ci, "RegExp.prototype.test")?;
    let s = arg_string(rt, ci, 0)?;
    let r = regexp_exec(rt, o, s)?;
    Ok(Value::bool(r != Value::NULL))
}

fn source(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    match regexp_parts(rt, ci.this) {
        Some((s, _, _)) if rt.heap.str_units(s).is_empty() => Ok(rt.new_str("(?:)")),
        Some((s, _, _)) => {
            // EscapeRegExpPattern: line terminators and unescaped `/`.
            let u = rt.heap.str_units(s).to_vec();
            let mut out = Vec::with_capacity(u.len());
            let mut esc = false;
            let mut class = false;
            for c in u {
                match c {
                    0x0A if !esc => out.extend("\\n".encode_utf16()),
                    0x0D if !esc => out.extend("\\r".encode_utf16()),
                    0x2028 if !esc => out.extend("\\u2028".encode_utf16()),
                    0x2029 if !esc => out.extend("\\u2029".encode_utf16()),
                    0x0A => out.push(u16::from(b'n')),
                    0x0D => out.push(u16::from(b'r')),
                    0x2028 => out.extend("u2028".encode_utf16()),
                    0x2029 => out.extend("u2029".encode_utf16()),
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
        None if ci.this == Value::object(rt.intr.regexp_proto) => Ok(rt.new_str("(?:)")),
        None => {
            Err(rt.type_error("RegExp.prototype.source getter called on incompatible receiver"))
        }
    }
}

fn flags(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("RegExp.prototype.flags getter called on non-object"));
    };
    let mut out = String::new();
    for (name, ch) in [
        ("hasIndices", 'd'),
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

fn flag(rt: &mut Runtime, ci: &CallInfo, pick: fn(Flags) -> bool, name: &str) -> JsResult<Value> {
    match regexp_parts(rt, ci.this) {
        Some((_, _, re)) => Ok(Value::bool(pick(re.flags()))),
        None if ci.this == Value::object(rt.intr.regexp_proto) => Ok(Value::UNDEFINED),
        None => Err(rt.type_error(&format!(
            "RegExp.prototype.{name} getter called on incompatible receiver"
        ))),
    }
}

fn dot_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.dot_all, "dotAll")
}

fn global(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.global, "global")
}

fn has_indices(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.has_indices, "hasIndices")
}

fn ignore_case(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.ignore_case, "ignoreCase")
}

fn multiline(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.multiline, "multiline")
}

fn sticky(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.sticky, "sticky")
}

fn unicode(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    flag(rt, ci, |f| f.unicode, "unicode")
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

/// `ToString(Get(rx, "flags"))` as units.
fn flags_of(rt: &mut Runtime, rx: ObjRef) -> JsResult<Vec<u16>> {
    let fk = rt.key("flags");
    let f = rt.get(rx, fk)?;
    rt.to_units(f)
}

fn set_last_index(rt: &mut Runtime, rx: ObjRef, v: f64) -> JsResult<()> {
    let lk = PropKey::Str(rt.names.last_index);
    rt.set(rx, lk, Value::number(v), true)
}

fn get_last_index(rt: &mut Runtime, rx: ObjRef) -> JsResult<f64> {
    let lk = PropKey::Str(rt.names.last_index);
    let v = rt.get(rx, lk)?;
    rt.to_length(v)
}

/// After an empty match: `lastIndex = AdvanceStringIndex(S, ToLength(lastIndex), u)`.
fn bump_last_index(rt: &mut Runtime, rx: ObjRef, s: StrRef, full_unicode: bool) -> JsResult<()> {
    let this_index = get_last_index(rt, rx)?;
    let next = advance_index(rt, s, this_index, full_unicode);
    set_last_index(rt, rx, next)
}

fn advance_index(rt: &mut Runtime, s: StrRef, i: f64, unicode: bool) -> f64 {
    if i + 1.0 >= rt.heap.str_len(s) as f64 || !unicode {
        return i + 1.0;
    }
    // Only a lead surrogate followed by a trail surrogate advances by two.
    let i = i as usize;
    let a = rt.heap.unit_at(s, i).unwrap_or(0);
    let b = rt.heap.unit_at(s, i + 1).unwrap_or(0);
    if (0xD800..0xDC00).contains(&a) && (0xDC00..0xE000).contains(&b) {
        (i + 2) as f64
    } else {
        (i + 1) as f64
    }
}

fn match_string(rt: &mut Runtime, result: Value) -> JsResult<Vec<u16>> {
    let Some(r) = result.as_object() else {
        return Ok(Vec::new());
    };
    let k = rt.key("0");
    let v = rt.get(r, k)?;
    rt.to_units(v)
}

fn sym_match(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rx = this_object(rt, ci, "RegExp.prototype[Symbol.match]")?;
    let s = arg_string(rt, ci, 0)?;
    let f = flags_of(rt, rx)?;
    if !f.contains(&u16::from(b'g')) {
        return regexp_exec(rt, rx, s);
    }
    let full_unicode = f.contains(&u16::from(b'u'));
    set_last_index(rt, rx, 0.0)?;
    let mut items = Vec::new();
    loop {
        let result = regexp_exec(rt, rx, s)?;
        if result == Value::NULL {
            if items.is_empty() {
                return Ok(Value::NULL);
            }
            return Ok(Value::object(rt.new_array(items)));
        }
        let m = match_string(rt, result)?;
        let empty = m.is_empty();
        let v = Value::string(rt.new_string_units(m));
        items.push(v);
        if empty {
            bump_last_index(rt, rx, s, full_unicode)?;
        }
        rt.check_native_tick()?;
    }
}

fn sym_match_all(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let r = this_object(rt, ci, "RegExp.prototype[Symbol.matchAll]")?;
    let s = arg_string(rt, ci, 0)?;
    let rc = Value::object(rt.intr.regexp_ctor);
    let c = rt.species_constructor(r, rc)?;
    let f = flags_of(rt, r)?;
    let global = f.contains(&u16::from(b'g'));
    let full_unicode = f.contains(&u16::from(b'u'));
    let fv = Value::string(rt.new_string_units(f));
    let matcher = rt.construct(c, &[Value::object(r), fv], None)?;
    let Some(mo) = matcher.as_object() else {
        return Err(rt.type_error("RegExp species constructor returned a non-object"));
    };
    let li = get_last_index(rt, r)?;
    set_last_index(rt, mo, li)?;
    let p = rt.intr.regexp_string_iter_proto;
    let it = rt.alloc_obj(
        Some(p),
        ObjClass::RegExpStringIter {
            matcher,
            s,
            global,
            unicode: full_unicode,
            done: false,
        },
    );
    Ok(Value::object(it))
}

fn string_iter_next(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let state = ci
        .this
        .as_object()
        .and_then(|o| match &rt.heap.obj(o)?.class {
            ObjClass::RegExpStringIter {
                matcher,
                s,
                global,
                unicode,
                done,
            } => Some((o, *matcher, *s, *global, *unicode, *done)),
            _ => None,
        });
    let Some((o, matcher, s, global, full_unicode, done)) = state else {
        return Err(rt.type_error("%RegExpStringIterator%.next called on incompatible receiver"));
    };
    if done {
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    let set_done = |rt: &mut Runtime| {
        if let Some(ObjClass::RegExpStringIter { done, .. }) =
            rt.heap.obj_mut(o).map(|x| &mut x.class)
        {
            *done = true;
        }
    };
    let Some(mo) = matcher.as_object() else {
        set_done(rt);
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    };
    let m = regexp_exec(rt, mo, s)?;
    if m == Value::NULL {
        set_done(rt);
        return Ok(rt.iter_result(Value::UNDEFINED, true));
    }
    if global {
        let ms = match_string(rt, m)?;
        if ms.is_empty() {
            bump_last_index(rt, mo, s, full_unicode)?;
        }
    } else {
        set_done(rt);
    }
    Ok(rt.iter_result(m, false))
}

fn sym_search(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rx = this_object(rt, ci, "RegExp.prototype[Symbol.search]")?;
    let s = arg_string(rt, ci, 0)?;
    let lk = PropKey::Str(rt.names.last_index);
    let previous = rt.get(rx, lk)?;
    if !rt.same_value(previous, Value::number(0.0)) {
        rt.set(rx, lk, Value::number(0.0), true)?;
    }
    let result = regexp_exec(rt, rx, s)?;
    rt.root(result);
    let current = rt.get(rx, lk)?;
    if !rt.same_value(current, previous) {
        rt.set(rx, lk, previous, true)?;
    }
    match result.as_object() {
        None => Ok(Value::number(-1.0)),
        Some(r) => {
            let ik = rt.key("index");
            rt.get(r, ik)
        }
    }
}

fn sym_split(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rx = this_object(rt, ci, "RegExp.prototype[Symbol.split]")?;
    let s = arg_string(rt, ci, 0)?;
    let limit = rt.arg(ci, 1);
    let rc = Value::object(rt.intr.regexp_ctor);
    let c = rt.species_constructor(rx, rc)?;
    let mut f = flags_of(rt, rx)?;
    let unicode_matching = f.contains(&u16::from(b'u'));
    if !f.contains(&u16::from(b'y')) {
        f.push(u16::from(b'y'));
    }
    let fv = Value::string(rt.new_string_units(f));
    let splitter = rt.construct(c, &[Value::object(rx), fv], None)?;
    let Some(sp) = splitter.as_object() else {
        return Err(rt.type_error("RegExp species constructor returned a non-object"));
    };
    let lim = if limit.is_undefined() {
        u32::MAX
    } else {
        rt.to_uint32(limit)?
    };
    let mut parts: Vec<Value> = Vec::new();
    if lim == 0 {
        return Ok(Value::object(rt.new_array(parts)));
    }
    let size = rt.heap.str_len(s);
    if size == 0 {
        let z = regexp_exec(rt, sp, s)?;
        if z == Value::NULL {
            parts.push(Value::string(s));
        }
        return Ok(Value::object(rt.new_array(parts)));
    }
    let mut p = 0usize;
    let mut q = p;
    while q < size {
        set_last_index(rt, sp, q as f64)?;
        let z = regexp_exec(rt, sp, s)?;
        rt.check_native_tick()?;
        let Some(zo) = z.as_object() else {
            q = advance_index(rt, s, q as f64, unicode_matching) as usize;
            continue;
        };
        let e = get_last_index(rt, sp)?.min(size as f64) as usize;
        if e == p {
            q = advance_index(rt, s, q as f64, unicode_matching) as usize;
            continue;
        }
        let tv = Value::string(rt.substring_of(s, p, q));
        parts.push(tv);
        if parts.len() as u32 == lim {
            return Ok(Value::object(rt.new_array(parts)));
        }
        p = e;
        let n = rt.length_of(zo)?;
        let captures = (n - 1.0).max(0.0) as usize;
        for i in 1..=captures {
            let k = rt.key(&i.to_string());
            let v = rt.get(zo, k)?;
            parts.push(v);
            if parts.len() as u32 == lim {
                return Ok(Value::object(rt.new_array(parts)));
            }
        }
        q = p;
    }
    let tv = Value::string(rt.substring_of(s, p.min(size), size));
    parts.push(tv);
    Ok(Value::object(rt.new_array(parts)))
}

/// `GetSubstitution` (ES2023 form: captures by number, `$<name>` through `named`).
pub(crate) fn get_substitution(
    rt: &mut Runtime,
    matched: &[u16],
    s: &[u16],
    position: usize,
    captures: &[Option<Vec<u16>>],
    named: Value,
    template: &[u16],
) -> JsResult<Vec<u16>> {
    let m = captures.len();
    let tail = (position + matched.len()).min(s.len());
    let mut out = Vec::with_capacity(template.len());
    let mut i = 0;
    let digit = |c: u16| (u16::from(b'0')..=u16::from(b'9')).contains(&c);
    while i < template.len() {
        let c = template[i];
        if c != u16::from(b'$') || i + 1 >= template.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let n = template[i + 1];
        match n {
            0x24 => {
                out.push(0x24);
                i += 2;
            }
            0x26 => {
                out.extend_from_slice(matched);
                i += 2;
            }
            0x60 => {
                out.extend_from_slice(&s[..position.min(s.len())]);
                i += 2;
            }
            0x27 => {
                out.extend_from_slice(&s[tail..]);
                i += 2;
            }
            _ if digit(n) => {
                let two = template.get(i + 2).copied().filter(|&d| digit(d));
                let d1 = usize::from(n - u16::from(b'0'));
                let (index, len) = match two {
                    Some(d2) => {
                        let idx = d1 * 10 + usize::from(d2 - u16::from(b'0'));
                        if idx >= 1 && idx <= m {
                            (idx, 3)
                        } else {
                            (d1, 2)
                        }
                    }
                    None => (d1, 2),
                };
                if index >= 1 && index <= m {
                    if let Some(cap) = &captures[index - 1] {
                        out.extend_from_slice(cap);
                    }
                } else {
                    out.extend_from_slice(&template[i..i + len]);
                }
                i += len;
            }
            0x3C => {
                if named.is_undefined() {
                    out.extend_from_slice(&template[i..i + 2]);
                    i += 2;
                    continue;
                }
                let Some(close) = template[i + 2..].iter().position(|&u| u == u16::from(b'>'))
                else {
                    out.extend_from_slice(&template[i..i + 2]);
                    i += 2;
                    continue;
                };
                let name = &template[i + 2..i + 2 + close];
                let no = rt.to_object(named)?;
                let k = rt.key_from_units(name);
                let v = rt.get(no, k)?;
                if !v.is_undefined() {
                    let u = rt.to_units(v)?;
                    out.extend_from_slice(&u);
                }
                i += close + 3;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
        if out.len() > MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
    }
    Ok(out)
}

fn sym_replace(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let rx = this_object(rt, ci, "RegExp.prototype[Symbol.replace]")?;
    let s = arg_string(rt, ci, 0)?;
    let mut replace_value = rt.arg(ci, 1);
    let functional = rt.is_callable(replace_value);
    if !functional {
        let r = rt.to_string(replace_value)?;
        replace_value = rt.root(Value::string(r));
    }
    let f = flags_of(rt, rx)?;
    let global = f.contains(&u16::from(b'g'));
    let mut full_unicode = false;
    if global {
        full_unicode = f.contains(&u16::from(b'u'));
        set_last_index(rt, rx, 0.0)?;
    }
    let mut results = Vec::new();
    loop {
        let result = regexp_exec(rt, rx, s)?;
        let Some(ro) = result.as_object() else {
            break;
        };
        results.push(ro);
        if !global {
            break;
        }
        let m = match_string(rt, result)?;
        if m.is_empty() {
            bump_last_index(rt, rx, s, full_unicode)?;
        }
        rt.check_native_tick()?;
    }
    let su: Vec<u16> = rt.heap.str_units(s).to_vec();
    let len_s = su.len();
    let mut acc: Vec<u16> = Vec::new();
    let mut next_source = 0usize;
    for r in results {
        let n = rt.length_of(r)?;
        let n_captures = (n - 1.0).max(0.0) as usize;
        let k0 = rt.key("0");
        let mv = rt.get(r, k0)?;
        let matched = rt.to_units(mv)?;
        let ik = rt.key("index");
        let pv = rt.get(r, ik)?;
        let position = rt.to_integer_or_infinity(pv)?.clamp(0.0, len_s as f64) as usize;
        let mut captures: Vec<Option<Vec<u16>>> = Vec::with_capacity(n_captures);
        let mut cap_values: Vec<Value> = Vec::with_capacity(n_captures);
        for i in 1..=n_captures {
            let k = rt.key(&i.to_string());
            let v = rt.get(r, k)?;
            if v.is_undefined() {
                captures.push(None);
                cap_values.push(Value::UNDEFINED);
            } else {
                let cs = rt.to_string(v)?;
                let cv = rt.root(Value::string(cs));
                captures.push(Some(rt.heap.str_units(cs).to_vec()));
                cap_values.push(cv);
            }
        }
        let gk = rt.key("groups");
        let named = rt.get(r, gk)?;
        let replacement = if functional {
            let mut args = Vec::with_capacity(n_captures + 4);
            let mvs = Value::string(rt.new_string_units(matched.clone()));
            args.push(mvs);
            args.extend_from_slice(&cap_values);
            args.push(Value::number(position as f64));
            args.push(Value::string(s));
            if !named.is_undefined() {
                args.push(named);
            }
            let v = rt.call(replace_value, Value::UNDEFINED, &args)?;
            rt.to_units(v)?
        } else {
            let named = if named.is_undefined() {
                named
            } else {
                Value::object(rt.to_object(named)?)
            };
            let template = rt.to_units(replace_value)?;
            get_substitution(rt, &matched, &su, position, &captures, named, &template)?
        };
        if position >= next_source {
            acc.extend_from_slice(&su[next_source..position]);
            acc.extend_from_slice(&replacement);
            next_source = position + matched.len();
        }
        if acc.len() > MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
    }
    if next_source < len_s {
        acc.extend_from_slice(&su[next_source..]);
    }
    Ok(Value::string(rt.new_string_units(acc)))
}
