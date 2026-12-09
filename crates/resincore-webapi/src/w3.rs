//! WP-W3 (phase-4 design §12, ADR 0032): the native half of the Web API library in
//! `w3.js`. The library runs once per realm with a private object of host functions (`N`)
//! that parse URLs, convert UTF-8, draw random bytes, hold response bodies and reach the
//! host through [`HostHooks`](crate::HostHooks) (fetch, cookies, storage, history,
//! navigation). Everything is bounded: buffered bodies, storage quota, pending requests.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

use resincore_common::atoms;
use resincore_dom::{NodeId, NodeRef};
use resincore_script::vm::{Exception, HostCall, Runtime, Value};
use resincore_url::Url;

use crate::hooks::{FetchCredentials, FetchMode, FetchRequest, StorageChange};
use crate::impls::{forms, with_doc, with_state};
use crate::state::WebState;

/// The library's source (an expression: a function of `N`).
const SOURCE: &str = include_str!("w3.js");

/// Most response bytes a realm holds at once (bodies not read yet).
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Most request body bytes script may send in one request.
const MAX_REQUEST_BODY: usize = 64 * 1024 * 1024;
/// Most bytes one `getRandomValues`/UUID call draws.
const MAX_RANDOM: usize = 65_536;
/// `localStorage`/`sessionStorage` quota per area, in UTF-16 code units of keys and values
/// (HTML §12.2.1 suggests 5 MiB).
pub(crate) const STORAGE_QUOTA: usize = 5 * 1024 * 1024;
/// Most bytes `TextEncoder`/`TextDecoder` convert in one call.
const MAX_CODEC_BYTES: usize = 64 * 1024 * 1024;

/// What the library keeps in the realm's state.
#[derive(Default)]
pub(crate) struct W3State {
    /// The library's answer function (`N.setDispatcher`), rooted.
    pub(crate) dispatcher: Option<resincore_script::vm::RootId>,
    /// Response bodies by id.
    pub(crate) bodies: HashMap<u32, Vec<u8>>,
    next_body: u32,
    body_bytes: usize,
    /// Storage areas (local, session), loaded from the host on first use.
    storage: [Option<Vec<(String, String)>>; 2],
    /// `history.length` when the document loaded (the host's).
    pub(crate) history_length: u32,
    /// Random generator: SipHash keyed from the OS through std's `RandomState`, in counter
    /// mode.
    rng: Option<(std::collections::hash_map::RandomState, u64)>,
}

impl W3State {
    /// Keep `bytes` as a body; `None` past [`MAX_BODY_BYTES`].
    pub(crate) fn add_body(&mut self, bytes: Vec<u8>) -> Option<u32> {
        if self.body_bytes.saturating_add(bytes.len()) > MAX_BODY_BYTES {
            return None;
        }
        let mut id = self.next_body.wrapping_add(1).max(1);
        while self.bodies.contains_key(&id) {
            id = id.wrapping_add(1).max(1);
        }
        self.next_body = id;
        self.body_bytes += bytes.len();
        self.bodies.insert(id, bytes);
        Some(id)
    }

    fn free_body(&mut self, id: u32) {
        if let Some(b) = self.bodies.remove(&id) {
            self.body_bytes = self.body_bytes.saturating_sub(b.len());
        }
    }

    fn random(&mut self, n: usize) -> Vec<u8> {
        let (state, counter) = self
            .rng
            .get_or_insert_with(|| (std::collections::hash_map::RandomState::new(), 0));
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let mut h = state.build_hasher();
            h.write_u64(*counter);
            *counter = counter.wrapping_add(1);
            for b in h.finish().to_le_bytes() {
                if out.len() < n {
                    out.push(b);
                }
            }
        }
        out
    }
}

type Native = fn(&mut Runtime, &HostCall) -> Result<Value, Exception>;

const NATIVES: &[(&str, Native)] = &[
    ("report", report),
    ("url", url),
    ("docURL", doc_url),
    ("encode", encode),
    ("decode", decode),
    ("latin1", latin1),
    ("random", random),
    ("fetch", fetch),
    ("abort", abort),
    ("setDispatcher", set_dispatcher),
    ("bodyText", body_text),
    ("bodyBytes", body_bytes),
    ("bodyLength", body_length),
    ("bodyFree", body_free),
    ("bodyClone", body_clone),
    ("formEntries", form_entries),
    ("storage", storage),
    ("historyLength", history_length),
    ("urlChanged", url_changed),
    ("go", go),
    ("navigate", navigate),
    ("cookie", cookie),
    ("setCookie", set_cookie),
];

/// Run the library in `rt` (once, after the bindings are installed).
pub(crate) fn install(rt: &mut Runtime) -> Result<(), Exception> {
    let n = rt.create_object(None);
    for (name, f) in NATIVES {
        let func = rt.create_host_function(name, 0, *f, 0, false)?;
        rt.define_value(n, name, Value::object(func), 0);
    }
    let lib = rt.run_nested_script(SOURCE)?;
    rt.call_function(lib, Value::UNDEFINED, &[Value::object(n)])?;
    Ok(())
}

fn state<R>(rt: &mut Runtime, f: impl FnOnce(&mut WebState) -> R) -> Result<R, Exception> {
    with_state(rt, f)
}

fn string_arg(rt: &mut Runtime, call: &HostCall, i: usize) -> Result<String, Exception> {
    rt.convert_to_string(call.arg(i))
}

fn number_arg(rt: &mut Runtime, call: &HostCall, i: usize) -> Result<f64, Exception> {
    rt.convert_to_number(call.arg(i))
}

fn str_value(rt: &mut Runtime, s: &str) -> Value {
    rt.create_string(s)
}

fn bytes_value(rt: &mut Runtime, b: &[u8]) -> Value {
    let items = b.iter().map(|&x| Value::number(f64::from(x))).collect();
    Value::object(rt.create_array(items))
}

/// An array-like of octets from script (`length` and indexed elements, each taken mod 256),
/// at most `max` long.
fn bytes_arg(rt: &mut Runtime, v: Value, max: usize) -> Result<Vec<u8>, Exception> {
    let Some(o) = v.as_object() else {
        return Ok(Vec::new());
    };
    let len = rt.get_property(o, "length")?;
    let len = rt.convert_to_number(len)?;
    let len = if len.is_finite() && len > 0.0 {
        len as usize
    } else {
        0
    };
    if len > max {
        return Err(rt.throw_range_error("too many bytes"));
    }
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let x = rt.get_property(o, &i.to_string())?;
        let x = rt.convert_to_number(x)?;
        out.push(if x.is_finite() {
            (x as i64 & 0xFF) as u8
        } else {
            0
        });
    }
    Ok(out)
}

fn strings_value(rt: &mut Runtime, items: &[String]) -> Value {
    let vals = items.iter().map(|s| rt.create_string(s)).collect();
    Value::object(rt.create_array(vals))
}

/// `N.report(e)`: report an exception a callback threw.
fn report(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let e = rt.throw_value(call.arg(0));
    crate::impls::event_target::report(rt, Err(e))?;
    Ok(Value::UNDEFINED)
}

/// The parts of `u` in the order `w3.js` expects (`PARTS`).
fn url_parts(u: &Url) -> [String; 11] {
    let host = match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    };
    [
        u.as_str().to_owned(),
        u.origin().ascii_serialization(),
        format!("{}:", u.scheme()),
        u.username().to_owned(),
        u.password().unwrap_or("").to_owned(),
        host,
        u.host_str().unwrap_or("").to_owned(),
        u.port().map(|p| p.to_string()).unwrap_or_default(),
        u.path().to_owned(),
        match u.query() {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        },
        match u.fragment() {
            Some(f) if !f.is_empty() => format!("#{f}"),
            _ => String::new(),
        },
    ]
}

/// `N.url(input, base?)`: the parts of the parsed URL, or `null`.
fn url(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let input = string_arg(rt, call, 0)?;
    let parsed = if call.arg(1).is_undefined() {
        Url::parse(&input).ok()
    } else {
        let base = string_arg(rt, call, 1)?;
        Url::parse(&base).ok().and_then(|b| b.join(&input).ok())
    };
    match parsed {
        Some(u) => Ok(strings_value(rt, &url_parts(&u))),
        None => Ok(Value::NULL),
    }
}

/// `N.docURL()`: the document's URL.
fn doc_url(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let u = state(rt, |s| s.info.url.clone())?;
    Ok(str_value(rt, &u))
}

/// `N.encode(s)`: UTF-8 bytes of `s` (lone surrogates as U+FFFD).
fn encode(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let s = string_arg(rt, call, 0)?;
    if s.len() > MAX_CODEC_BYTES {
        return Err(rt.throw_range_error("string too long to encode"));
    }
    Ok(bytes_value(rt, s.as_bytes()))
}

/// `N.decode(bytes, fatal, stripBom?)`: UTF-8 text, `null` if `fatal` and the bytes are not
/// UTF-8.
fn decode(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let b = bytes_arg(rt, call.arg(0), MAX_CODEC_BYTES)?;
    let fatal = rt.convert_to_boolean(call.arg(1));
    let strip = rt.convert_to_boolean(call.arg(2));
    let text = match std::str::from_utf8(&b) {
        Ok(t) => t.to_owned(),
        Err(_) if fatal => return Ok(Value::NULL),
        Err(_) => String::from_utf8_lossy(&b).into_owned(),
    };
    let text = if strip {
        text.strip_prefix('\u{FEFF}').unwrap_or(&text)
    } else {
        &text
    };
    Ok(str_value(rt, text))
}

/// Windows-1252 code points of bytes 0x80..0xA0 (Encoding §9.1).
const W1252: [u16; 32] = [
    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
];

/// `N.latin1(bytes)`: windows-1252 text.
fn latin1(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let b = bytes_arg(rt, call.arg(0), MAX_CODEC_BYTES)?;
    let s: String = b
        .iter()
        .map(|&x| match x {
            0x80..=0x9F => {
                char::from_u32(u32::from(W1252[usize::from(x - 0x80)])).unwrap_or('\u{FFFD}')
            }
            _ => char::from(x),
        })
        .collect();
    Ok(str_value(rt, &s))
}

/// `N.random(n)`: `n` random bytes.
fn random(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let n = number_arg(rt, call, 0)?;
    let n = if n.is_finite() && n > 0.0 {
        (n as usize).min(MAX_RANDOM)
    } else {
        0
    };
    let b = state(rt, |s| s.w3.random(n))?;
    Ok(bytes_value(rt, &b))
}

/// `N.fetch(id, method, url, flatHeaders, body, mode, credentials, follow)`: hand the
/// request to the host; `false` if it refused.
fn fetch(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = number_arg(rt, call, 0)?;
    let id = if id.is_finite() && id >= 0.0 {
        id as u32
    } else {
        0
    };
    let method = string_arg(rt, call, 1)?;
    let url = string_arg(rt, call, 2)?;
    let mut headers = Vec::new();
    if let Some(o) = call.arg(3).as_object() {
        let len = rt.get_property(o, "length")?;
        let len = rt.convert_to_number(len)?;
        let len = if len.is_finite() && len > 0.0 {
            (len as usize).min(2 * 256)
        } else {
            0
        };
        let mut i = 0;
        while i + 1 < len {
            let n = rt.get_property(o, &i.to_string())?;
            let v = rt.get_property(o, &(i + 1).to_string())?;
            headers.push((rt.convert_to_string(n)?, rt.convert_to_string(v)?));
            i += 2;
        }
    }
    let body = match call.arg(4) {
        v if v.is_nullish() => None,
        v => Some(bytes_arg(rt, v, MAX_REQUEST_BODY)?),
    };
    let mode = match string_arg(rt, call, 5)?.as_str() {
        "no-cors" => FetchMode::NoCors,
        "same-origin" => FetchMode::SameOrigin,
        _ => FetchMode::Cors,
    };
    let credentials = match string_arg(rt, call, 6)?.as_str() {
        "omit" => FetchCredentials::Omit,
        "include" => FetchCredentials::Include,
        _ => FetchCredentials::SameOrigin,
    };
    let follow_redirects = rt.convert_to_boolean(call.arg(7));
    let req = FetchRequest {
        id,
        method,
        url,
        headers,
        body,
        mode,
        credentials,
        follow_redirects,
    };
    let ok = state(rt, |s| s.hooks.fetch(&req))?;
    Ok(Value::bool(ok))
}

/// `N.abort(id)`.
fn abort(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = number_arg(rt, call, 0)?;
    let id = if id.is_finite() && id >= 0.0 {
        id as u32
    } else {
        0
    };
    state(rt, |s| s.hooks.abort_fetch(id))?;
    Ok(Value::UNDEFINED)
}

/// `N.setDispatcher(f)`: the function the realm calls with fetch answers.
fn set_dispatcher(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let f = call.arg(0);
    if !rt.is_callable_value(f) {
        return Err(rt.throw_type_error("dispatcher is not callable"));
    }
    let Some(root) = rt.add_root(f) else {
        return Err(rt.throw_range_error("too many roots"));
    };
    if let Some(old) = state(rt, |s| s.w3.dispatcher.replace(root))? {
        rt.remove_root(old);
    }
    Ok(Value::UNDEFINED)
}

fn body_id(rt: &mut Runtime, call: &HostCall) -> Result<u32, Exception> {
    let id = number_arg(rt, call, 0)?;
    Ok(if id.is_finite() && id >= 0.0 {
        id as u32
    } else {
        0
    })
}

/// `N.bodyText(id)`: the body as UTF-8 text (lossy, BOM dropped).
fn body_text(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = body_id(rt, call)?;
    let text = state(rt, |s| {
        s.w3.bodies.get(&id).map(|b| {
            let t = String::from_utf8_lossy(b);
            t.strip_prefix('\u{FEFF}').unwrap_or(&t).to_owned()
        })
    })?;
    Ok(str_value(rt, &text.unwrap_or_default()))
}

/// `N.bodyBytes(id)`: the body's bytes.
fn body_bytes(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = body_id(rt, call)?;
    let b = state(rt, |s| s.w3.bodies.get(&id).cloned())?.unwrap_or_default();
    Ok(bytes_value(rt, &b))
}

/// `N.bodyLength(id)`.
fn body_length(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = body_id(rt, call)?;
    let n = state(rt, |s| s.w3.bodies.get(&id).map_or(0, Vec::len))?;
    Ok(Value::number(n as f64))
}

/// `N.bodyFree(id)`.
fn body_free(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = body_id(rt, call)?;
    state(rt, |s| s.w3.free_body(id))?;
    Ok(Value::UNDEFINED)
}

/// `N.bodyClone(id)`: a copy under a new id.
fn body_clone(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let id = body_id(rt, call)?;
    let copy = state(rt, |s| {
        let b = s.w3.bodies.get(&id).cloned().unwrap_or_default();
        s.w3.add_body(b)
    })?;
    match copy {
        Some(c) => Ok(Value::number(f64::from(c))),
        None => Err(rt.throw_range_error("too many response bytes held")),
    }
}

/// `N.formEntries(form)`: the form's entry list (HTML "construct the entry list"; string
/// entries only: file inputs contribute nothing).
fn form_entries(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let Some(o) = call.arg(0).as_object() else {
        return Ok(Value::object(rt.create_array(Vec::new())));
    };
    let form = crate::binding::object_node(rt, o)?;
    let controls = with_doc(rt, |d| {
        let Some(root) = d.get(d.root()) else {
            return Vec::new();
        };
        root.descendants()
            .filter(|n| {
                n.is_html(atoms::INPUT)
                    || n.is_html(atoms::SELECT)
                    || n.is_html(atoms::TEXTAREA)
                    || n.is_html(atoms::BUTTON)
            })
            .map(NodeRef::id)
            .collect::<Vec<NodeId>>()
    })?;
    let mut entries: Vec<Value> = Vec::new();
    for c in controls {
        if forms::form_owner(rt, c)? != Some(form) {
            continue;
        }
        let (tag, name, disabled, ty) = crate::impls::with_node(rt, c, |n| {
            let attr = |a| n.attr(a).map(str::to_owned);
            (
                n.local_name().to_owned(),
                attr(atoms::NAME).unwrap_or_default(),
                n.attr(atoms::DISABLED).is_some(),
                attr(atoms::TYPE).unwrap_or_default().to_ascii_lowercase(),
            )
        })?;
        if name.is_empty() || disabled || tag == "button" {
            continue;
        }
        let value = match tag.as_str() {
            "input" => {
                if matches!(
                    ty.as_str(),
                    "submit" | "reset" | "button" | "image" | "file"
                ) {
                    continue;
                }
                if matches!(ty.as_str(), "checkbox" | "radio") {
                    if !forms::checkedness(rt, c)? {
                        continue;
                    }
                    let v = forms::input::value(rt, c)?;
                    if v.is_empty() { "on".to_owned() } else { v }
                } else {
                    forms::input::value(rt, c)?
                }
            }
            "textarea" => forms::textarea::value(rt, c)?,
            _ => forms::select::value(rt, c)?,
        };
        let pair = strings_value(rt, &[name, value]);
        entries.push(pair);
    }
    Ok(Value::object(rt.create_array(entries)))
}

/// Load storage area `area` from the host if needed.
fn area(s: &mut WebState, session: bool) -> &mut Vec<(String, String)> {
    let i = usize::from(session);
    if s.w3.storage[i].is_none() {
        let mut items = s.hooks.storage(session);
        // Keep the host's items within the quota.
        let mut used = 0usize;
        items.retain(|(k, v)| {
            used = used.saturating_add(utf16_len(k) + utf16_len(v));
            used <= STORAGE_QUOTA
        });
        s.w3.storage[i] = Some(items);
    }
    s.w3.storage[i].get_or_insert_with(Vec::new)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `N.storage(session, op, a, b)`: `get`, `set` (`false` past the quota), `remove`,
/// `clear`, `key`, `length`, `keys`.
fn storage(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let session = rt.convert_to_boolean(call.arg(0));
    let op = string_arg(rt, call, 1)?;
    match op.as_str() {
        "get" => {
            let k = string_arg(rt, call, 2)?;
            let v = state(rt, |s| {
                area(s, session)
                    .iter()
                    .find(|e| e.0 == k)
                    .map(|e| e.1.clone())
            })?;
            Ok(match v {
                Some(v) => str_value(rt, &v),
                None => Value::NULL,
            })
        }
        "set" => {
            let k = string_arg(rt, call, 2)?;
            let v = string_arg(rt, call, 3)?;
            let ok = state(rt, |s| {
                let items = area(s, session);
                let used: usize = items
                    .iter()
                    .filter(|e| e.0 != k)
                    .map(|e| utf16_len(&e.0) + utf16_len(&e.1))
                    .sum();
                if used.saturating_add(utf16_len(&k) + utf16_len(&v)) > STORAGE_QUOTA {
                    return false;
                }
                match items.iter_mut().find(|e| e.0 == k) {
                    Some(e) if e.1 == v => return true,
                    Some(e) => e.1 = v.clone(),
                    None => items.push((k.clone(), v.clone())),
                }
                s.hooks
                    .storage_changed(session, &StorageChange::Set { key: k, value: v });
                true
            })?;
            Ok(Value::bool(ok))
        }
        "remove" => {
            let k = string_arg(rt, call, 2)?;
            state(rt, |s| {
                let items = area(s, session);
                if let Some(i) = items.iter().position(|e| e.0 == k) {
                    items.remove(i);
                    s.hooks.storage_changed(session, &StorageChange::Remove(k));
                }
            })?;
            Ok(Value::UNDEFINED)
        }
        "clear" => {
            state(rt, |s| {
                let items = area(s, session);
                if !items.is_empty() {
                    items.clear();
                    s.hooks.storage_changed(session, &StorageChange::Clear);
                }
            })?;
            Ok(Value::UNDEFINED)
        }
        "key" => {
            let i = number_arg(rt, call, 2)?;
            let k = state(rt, |s| {
                let items = area(s, session);
                (i.is_finite() && i >= 0.0)
                    .then(|| items.get(i as usize).map(|e| e.0.clone()))
                    .flatten()
            })?;
            Ok(match k {
                Some(k) => str_value(rt, &k),
                None => Value::NULL,
            })
        }
        "length" => {
            let n = state(rt, |s| area(s, session).len())?;
            Ok(Value::number(n as f64))
        }
        "keys" => {
            let keys: Vec<String> = state(rt, |s| {
                area(s, session).iter().map(|e| e.0.clone()).collect()
            })?;
            Ok(strings_value(rt, &keys))
        }
        _ => Err(rt.throw_type_error("unknown storage operation")),
    }
}

/// `N.historyLength()`.
fn history_length(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let n = state(rt, |s| s.w3.history_length.max(1))?;
    Ok(Value::number(f64::from(n)))
}

/// `N.urlChanged(url, replace)`: `pushState`/`replaceState`/fragment change: the document's
/// URL is now `url`.
fn url_changed(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let url = string_arg(rt, call, 0)?;
    let replace = rt.convert_to_boolean(call.arg(1));
    state(rt, |s| {
        s.info.url.clone_from(&url);
        s.hooks.url_changed(&url, replace);
    })?;
    Ok(Value::UNDEFINED)
}

/// `N.go(delta)`.
fn go(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let d = number_arg(rt, call, 0)?;
    let d = if d.is_finite() {
        d.clamp(-1e6, 1e6) as i32
    } else {
        0
    };
    state(rt, |s| s.hooks.history_go(d))?;
    Ok(Value::UNDEFINED)
}

/// `N.navigate(url, replace)`.
fn navigate(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let url = string_arg(rt, call, 0)?;
    let replace = rt.convert_to_boolean(call.arg(1));
    state(rt, |s| s.hooks.navigate(&url, replace))?;
    Ok(Value::UNDEFINED)
}

/// `N.cookie()`.
fn cookie(rt: &mut Runtime, _call: &HostCall) -> Result<Value, Exception> {
    let c = state(rt, |s| s.hooks.cookie())?;
    Ok(str_value(rt, &c))
}

/// `N.setCookie(value)`.
fn set_cookie(rt: &mut Runtime, call: &HostCall) -> Result<Value, Exception> {
    let v = string_arg(rt, call, 0)?;
    if v.len() <= 4096 * 2 {
        state(rt, |s| s.hooks.set_cookie(&v))?;
    }
    Ok(Value::UNDEFINED)
}

/// Call the library's answer function with `args`.
pub(crate) fn dispatch(rt: &mut Runtime, args: &[Value]) -> Result<(), Exception> {
    let Some(root) = state(rt, |s| s.w3.dispatcher)? else {
        return Ok(());
    };
    let f = rt.root_value(root);
    rt.call_function(f, Value::UNDEFINED, args)?;
    Ok(())
}

/// Make the dispatcher's arguments for a delivered response.
pub(crate) fn response_args(
    rt: &mut Runtime,
    id: u32,
    r: &crate::hooks::FetchResponse,
    body: u32,
) -> Vec<Value> {
    let mut flat = Vec::with_capacity(r.headers.len() * 2);
    for (n, v) in &r.headers {
        flat.push(rt.create_string(n));
        flat.push(rt.create_string(v));
    }
    let headers = Value::object(rt.create_array(flat));
    let status_text = rt.create_string(&r.status_text);
    let url = rt.create_string(&r.url);
    vec![
        Value::number(f64::from(id)),
        Value::bool(true),
        Value::number(f64::from(r.status)),
        status_text,
        url,
        headers,
        Value::number(f64::from(body)),
        Value::bool(r.redirected),
        Value::bool(r.opaque),
    ]
}
