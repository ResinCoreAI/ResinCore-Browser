//! A small `Intl` (ECMA-402): `Intl.DateTimeFormat`, `Intl.NumberFormat`,
//! `Intl.getCanonicalLocales`, and the locale-sensitive `Date.prototype.toLocale*String`
//! and `Number.prototype.toLocaleString` built on them.
//!
//! Only English data is built in: `en-US`, `en-GB` (also used for `en-AU`, `en-NZ` and
//! `en-IE`) and generic `en`, with the patterns Chrome (ICU) produces for them.
//! Any other locale resolves to the default locale, `en-US`. Time zones: the local zone
//! (the [`DateHost`](super::date::DateHost), also when named), UTC, fixed offsets and
//! `Etc/GMT±n`; another IANA name is accepted and kept for `resolvedOptions`, but formats in
//! UTC (there is no time zone database).

use crate::vm::heap::{ObjClass, PropKey, WC};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{ObjRef, Value};

use super::date::{self, Comp};

/// The default locale (what `navigator.language` reports).
const DEFAULT_LOCALE: &str = "en-US";

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The patterns a locale uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loc {
    /// `en`, `en-US` and other English locales: month first, 12-hour clock.
    Us,
    /// `en-GB` and its relatives: day first, 24-hour clock.
    Gb,
}

/// The object data of an `Intl` service object.
pub(crate) struct IntlObj {
    pub(crate) kind: IntlKind,
    /// `[[BoundFormat]]`.
    pub(crate) bound: Option<ObjRef>,
}

pub(crate) enum IntlKind {
    DateTime(DtfOpts),
    Number(NfOpts),
}

// ---------- options ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Text {
    Narrow,
    Short,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Num {
    Numeric,
    TwoDigit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Month {
    Num(Num),
    Text(Text),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    Full,
    Long,
    Medium,
    Short,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hc {
    H11,
    H12,
    H23,
    H24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TzName {
    Short,
    Long,
}

/// The time zone a format uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Tz {
    /// The host's local zone.
    Local,
    Utc,
    /// A fixed offset in minutes.
    Offset(i32),
}

/// The fields a date-time format shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fields {
    pub(crate) weekday: Option<Text>,
    pub(crate) year: Option<Num>,
    pub(crate) month: Option<Month>,
    pub(crate) day: Option<Num>,
    pub(crate) hour: Option<Num>,
    pub(crate) minute: Option<Num>,
    pub(crate) second: Option<Num>,
    pub(crate) fsd: Option<u8>,
    pub(crate) tz_name: Option<TzName>,
}

/// A resolved `Intl.DateTimeFormat`.
#[derive(Clone, Debug)]
pub(crate) struct DtfOpts {
    pub(crate) locale: String,
    pub(crate) loc: Loc,
    pub(crate) tz: Tz,
    pub(crate) tz_id: String,
    /// Set when the format shows hours.
    pub(crate) hc: Option<Hc>,
    pub(crate) fields: Fields,
    pub(crate) date_style: Option<Style>,
    pub(crate) time_style: Option<Style>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Required {
    Date,
    Time,
    Any,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Defaults {
    Date,
    Time,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NfStyle {
    Decimal,
    Percent,
    Currency,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CurDisplay {
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

/// A resolved `Intl.NumberFormat`.
#[derive(Clone, Debug)]
pub(crate) struct NfOpts {
    pub(crate) locale: String,
    pub(crate) style: NfStyle,
    pub(crate) currency: Option<String>,
    pub(crate) cur_display: CurDisplay,
    pub(crate) min_int: u32,
    pub(crate) min_frac: u32,
    pub(crate) max_frac: u32,
    pub(crate) sig: Option<(u32, u32)>,
    pub(crate) grouping: bool,
}

// ---------- realm setup ----------

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let intl = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.set_global_prop("Intl", Value::object(intl));
    let tag = PropKey::Sym(rt.names.sym_to_string_tag);
    let v = rt.new_str("Intl");
    rt.put(intl, tag, v, crate::vm::heap::CONFIGURABLE);
    rt.define_method(intl, "getCanonicalLocales", 1, get_canonical_locales);

    let dp = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    let dc = ctor(rt, intl, "DateTimeFormat", dtf_ctor, dp);
    rt.define_method(dc, "supportedLocalesOf", 1, supported_locales_of);
    let methods: [(&str, u32, NativeFn); 2] = [
        ("formatToParts", 1, dtf_format_to_parts),
        ("resolvedOptions", 0, dtf_resolved_options),
    ];
    for (name, len, f) in methods {
        rt.define_method(dp, name, len, f);
    }
    let fk = rt.key("format");
    rt.define_getter(dp, fk, "format", dtf_format_getter);
    let v = rt.new_str("Intl.DateTimeFormat");
    rt.put(dp, tag, v, crate::vm::heap::CONFIGURABLE);

    let np = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    let nc = ctor(rt, intl, "NumberFormat", nf_ctor, np);
    rt.define_method(nc, "supportedLocalesOf", 1, supported_locales_of);
    rt.define_method(np, "formatToParts", 1, nf_format_to_parts);
    rt.define_method(np, "resolvedOptions", 0, nf_resolved_options);
    let fk = rt.key("format");
    rt.define_getter(np, fk, "format", nf_format_getter);
    let v = rt.new_str("Intl.NumberFormat");
    rt.put(np, tag, v, crate::vm::heap::CONFIGURABLE);
}

/// A constructor on `Intl` whose function data is its default prototype.
fn ctor(rt: &mut Runtime, intl: ObjRef, name: &str, f: NativeFn, proto: ObjRef) -> ObjRef {
    let c = rt.make_ctor(name, 0, f, proto);
    if let Some(ObjClass::Native(n)) = rt.heap.obj_mut(c).map(|o| &mut o.class) {
        n.data = Value::object(proto);
    }
    rt.put_str(intl, name, Value::object(c), WC);
    c
}

// ---------- locales ----------

/// A canonical BCP 47 tag (case-normalized), or `None` when `s` is not well-formed.
fn canonical_tag(s: &str) -> Option<String> {
    let parts: Vec<&str> = s.split('-').collect();
    let lang = parts.first()?;
    let lang_ok =
        matches!(lang.len(), 2 | 3 | 5..=8) && lang.chars().all(|c| c.is_ascii_alphabetic());
    if !lang_ok {
        return None;
    }
    let mut out = lang.to_ascii_lowercase();
    let mut in_ext = false;
    for (i, p) in parts.iter().enumerate().skip(1) {
        if p.is_empty() || p.len() > 8 || !p.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        out.push('-');
        if p.len() == 1 {
            in_ext = true;
        }
        if !in_ext && i <= 2 && p.len() == 4 && p.chars().all(|c| c.is_ascii_alphabetic()) {
            let mut cs = p.chars();
            if let Some(f) = cs.next() {
                out.push(f.to_ascii_uppercase());
            }
            out.push_str(&cs.as_str().to_ascii_lowercase());
        } else if !in_ext && p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()) {
            out.push_str(&p.to_ascii_uppercase());
        } else {
            out.push_str(&p.to_ascii_lowercase());
        }
    }
    Some(out)
}

/// `CanonicalizeLocaleList`.
fn locale_list(rt: &mut Runtime, v: Value) -> JsResult<Vec<String>> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    let items: Vec<Value> = if v.as_string().is_some() {
        vec![v]
    } else {
        let o = rt.to_object(v)?;
        let len = rt.length_of(o)?;
        let mut items = Vec::new();
        let mut i = 0.0;
        while i < len {
            let k = rt.key(&format!("{i}"));
            if rt.has_property(o, k)? {
                let e = rt.get(o, k)?;
                if e.as_string().is_none() && !e.is_object() {
                    return Err(rt.type_error("Language ID should be string or object."));
                }
                items.push(e);
            }
            i += 1.0;
        }
        items
    };
    let mut out: Vec<String> = Vec::new();
    for e in items {
        let u = rt.to_units(e)?;
        let s = String::from_utf16_lossy(&u);
        let Some(tag) = canonical_tag(&s) else {
            return Err(rt.range_error(&format!("Incorrect locale information provided: {s}")));
        };
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    Ok(out)
}

/// The supported locale a canonical tag maps to, or `None` for a language without data.
fn lookup(tag: &str) -> Option<(String, Loc)> {
    // Drop the Unicode and private-use extensions.
    let base: Vec<&str> = tag.split('-').take_while(|p| p.len() != 1).collect();
    if base.first() != Some(&"en") {
        return None;
    }
    let region = base.iter().skip(1).find(|p| p.len() == 2);
    Some(match region {
        Some(&"GB") => ("en-GB".into(), Loc::Gb),
        Some(r @ (&"AU" | &"NZ" | &"IE")) => (format!("en-{r}"), Loc::Gb),
        Some(&"US") => ("en-US".into(), Loc::Us),
        _ => ("en".into(), Loc::Us),
    })
}

/// `ResolveLocale` over the built-in data.
fn resolve_locale(rt: &mut Runtime, locales: Value) -> JsResult<(String, Loc)> {
    let list = locale_list(rt, locales)?;
    Ok(list
        .iter()
        .find_map(|t| lookup(t))
        .unwrap_or_else(|| (DEFAULT_LOCALE.into(), Loc::Us)))
}

fn get_canonical_locales(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let list = locale_list(rt, v)?;
    let items: Vec<Value> = list.iter().map(|s| rt.new_str(s)).collect();
    Ok(Value::object(rt.new_array(items)))
}

fn supported_locales_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let list = locale_list(rt, v)?;
    let items: Vec<Value> = list
        .iter()
        .filter(|t| lookup(t).is_some())
        .map(|s| rt.new_str(s))
        .collect();
    Ok(Value::object(rt.new_array(items)))
}

// ---------- option reading ----------

/// The options argument as an object (`undefined` → none).
fn options_obj(rt: &mut Runtime, v: Value) -> JsResult<Option<ObjRef>> {
    if v.is_undefined() {
        Ok(None)
    } else {
        rt.to_object(v).map(Some)
    }
}

/// `GetOption` for a string option: the index of the value in `allowed`.
fn opt_str(
    rt: &mut Runtime,
    o: Option<ObjRef>,
    name: &str,
    allowed: &[&str],
) -> JsResult<Option<usize>> {
    let Some(s) = opt_string(rt, o, name)? else {
        return Ok(None);
    };
    match allowed.iter().position(|a| *a == s) {
        Some(i) => Ok(Some(i)),
        None => Err(rt.range_error(&format!(
            "Value {s} out of range for Intl options property {name}"
        ))),
    }
}

/// A string option without a fixed set of values.
fn opt_string(rt: &mut Runtime, o: Option<ObjRef>, name: &str) -> JsResult<Option<String>> {
    let Some(o) = o else { return Ok(None) };
    let k = rt.key(name);
    let v = rt.get(o, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let u = rt.to_units(v)?;
    Ok(Some(String::from_utf16_lossy(&u)))
}

fn opt_bool(rt: &mut Runtime, o: Option<ObjRef>, name: &str) -> JsResult<Option<bool>> {
    let Some(o) = o else { return Ok(None) };
    let k = rt.key(name);
    let v = rt.get(o, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    Ok(Some(rt.to_boolean(v)))
}

/// `GetNumberOption`.
fn opt_num(
    rt: &mut Runtime,
    o: Option<ObjRef>,
    name: &str,
    min: u32,
    max: u32,
) -> JsResult<Option<u32>> {
    let Some(o) = o else { return Ok(None) };
    let k = rt.key(name);
    let v = rt.get(o, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let n = rt.to_number(v)?;
    if n.is_nan() || n < f64::from(min) || n > f64::from(max) {
        return Err(rt.range_error(&format!("{name} value is out of range.")));
    }
    Ok(Some(n.floor() as u32))
}

const TEXT: [&str; 3] = ["narrow", "short", "long"];
const NUM: [&str; 2] = ["numeric", "2-digit"];
const STYLES: [&str; 4] = ["full", "long", "medium", "short"];
const TEXT_V: [Text; 3] = [Text::Narrow, Text::Short, Text::Long];
const NUM_V: [Num; 2] = [Num::Numeric, Num::TwoDigit];
const STYLE_V: [Style; 4] = [Style::Full, Style::Long, Style::Medium, Style::Short];

/// `CreateDateTimeFormat` with the `required`/`defaults` of the caller.
pub(crate) fn create_dtf(
    rt: &mut Runtime,
    locales: Value,
    options: Value,
    required: Required,
    defaults: Defaults,
) -> JsResult<DtfOpts> {
    let (locale, loc) = resolve_locale(rt, locales)?;
    let o = options_obj(rt, options)?;
    opt_str(rt, o, "localeMatcher", &["lookup", "best fit"])?;
    opt_string(rt, o, "calendar")?;
    opt_string(rt, o, "numberingSystem")?;
    let hour12 = opt_bool(rt, o, "hour12")?;
    let hc_opt = opt_str(rt, o, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    let tz_v = opt_string(rt, o, "timeZone")?;
    let (tz, tz_id) = match tz_v {
        None => (Tz::Local, rt.date_host.time_zone_name()),
        Some(s) => match parse_time_zone(&s, &rt.date_host.time_zone_name()) {
            Some(x) => x,
            None => return Err(rt.range_error(&format!("Invalid time zone specified: {s}"))),
        },
    };
    let mut f = Fields {
        weekday: opt_str(rt, o, "weekday", &TEXT)?.map(|i| TEXT_V[i]),
        ..Fields::default()
    };
    opt_str(rt, o, "era", &TEXT)?;
    f.year = opt_str(rt, o, "year", &NUM)?.map(|i| NUM_V[i]);
    f.month = opt_str(
        rt,
        o,
        "month",
        &["numeric", "2-digit", "narrow", "short", "long"],
    )?
    .map(|i| match i {
        0 => Month::Num(Num::Numeric),
        1 => Month::Num(Num::TwoDigit),
        _ => Month::Text(TEXT_V[i - 2]),
    });
    f.day = opt_str(rt, o, "day", &NUM)?.map(|i| NUM_V[i]);
    let day_period = opt_str(rt, o, "dayPeriod", &TEXT)?;
    f.hour = opt_str(rt, o, "hour", &NUM)?.map(|i| NUM_V[i]);
    f.minute = opt_str(rt, o, "minute", &NUM)?.map(|i| NUM_V[i]);
    f.second = opt_str(rt, o, "second", &NUM)?.map(|i| NUM_V[i]);
    f.fsd = opt_num(rt, o, "fractionalSecondDigits", 1, 3)?.map(|n| n as u8);
    f.tz_name = opt_str(rt, o, "timeZoneName", &["short", "long"])?
        .map(|i| if i == 0 { TzName::Short } else { TzName::Long });
    opt_str(rt, o, "formatMatcher", &["basic", "best fit"])?;
    let date_style = opt_str(rt, o, "dateStyle", &STYLES)?.map(|i| STYLE_V[i]);
    let time_style = opt_str(rt, o, "timeStyle", &STYLES)?.map(|i| STYLE_V[i]);
    let has_date = f.weekday.is_some() || f.year.is_some() || f.month.is_some() || f.day.is_some();
    let has_time = day_period.is_some()
        || f.hour.is_some()
        || f.minute.is_some()
        || f.second.is_some()
        || f.fsd.is_some();
    if date_style.is_some() || time_style.is_some() {
        if has_date || has_time || f.tz_name.is_some() {
            return Err(rt.type_error("Can't set option dateStyle or timeStyle with other options"));
        }
        if required == Required::Date && time_style.is_some() {
            return Err(rt.type_error("Invalid option : timeStyle"));
        }
        if required == Required::Time && date_style.is_some() {
            return Err(rt.type_error("Invalid option : dateStyle"));
        }
    } else {
        let need = match required {
            Required::Date => !has_date,
            Required::Time => !has_time,
            Required::Any => !has_date && !has_time,
        };
        if need && matches!(defaults, Defaults::Date | Defaults::All) {
            f.year = Some(Num::Numeric);
            f.month = Some(Month::Num(Num::Numeric));
            f.day = Some(Num::Numeric);
        }
        if need && matches!(defaults, Defaults::Time | Defaults::All) {
            f.hour = Some(Num::Numeric);
            f.minute = Some(Num::Numeric);
            f.second = Some(Num::Numeric);
        }
    }
    let shows_hour = f.hour.is_some() || time_style.is_some();
    let hc = shows_hour.then(|| match (hour12, hc_opt) {
        (Some(true), _) => Hc::H12,
        (Some(false), _) => Hc::H23,
        (None, Some(i)) => [Hc::H11, Hc::H12, Hc::H23, Hc::H24][i],
        (None, None) => match loc {
            Loc::Us => Hc::H12,
            Loc::Gb => Hc::H23,
        },
    });
    Ok(DtfOpts {
        locale,
        loc,
        tz,
        tz_id,
        hc,
        fields: f,
        date_style,
        time_style,
    })
}

/// A `timeZone` option: UTC aliases, `±hh[:mm]` offsets, `Etc/GMT±n`, the local zone's name
/// and other IANA-like names.
fn parse_time_zone(s: &str, local: &str) -> Option<(Tz, String)> {
    let lower = s.to_ascii_lowercase();
    if local != "UTC" && lower.eq_ignore_ascii_case(local) {
        return Some((Tz::Local, local.to_owned()));
    }
    // `Etc/GMT-7` is seven hours east of UTC (POSIX signs).
    if let Some(rest) = lower.strip_prefix("etc/gmt")
        && let Some(sign) = rest.chars().next().filter(|c| matches!(c, '+' | '-'))
        && let Ok(h) = rest[1..].parse::<i32>()
        && rest[1..].bytes().all(|b| b.is_ascii_digit())
        && (1..=14).contains(&h)
    {
        let east = if sign == '-' { h } else { -h };
        return Some((Tz::Offset(east * 60), format!("Etc/GMT{sign}{h}")));
    }
    if matches!(
        lower.as_str(),
        "utc"
            | "etc/utc"
            | "gmt"
            | "etc/gmt"
            | "uct"
            | "etc/uct"
            | "universal"
            | "etc/universal"
            | "zulu"
            | "etc/zulu"
            | "etc/gmt0"
            | "etc/gmt+0"
            | "etc/gmt-0"
            | "gmt0"
    ) {
        return Some((Tz::Utc, "UTC".into()));
    }
    if let Some(rest) = s
        .strip_prefix('+')
        .map(|r| (1, r))
        .or_else(|| s.strip_prefix('-').map(|r| (-1, r)))
    {
        let (sign, r) = rest;
        let digits: String = r.chars().filter(|c| *c != ':').collect();
        if !(digits.len() == 2 || digits.len() == 4) || !digits.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let h: i32 = digits[..2].parse().ok()?;
        let m: i32 = if digits.len() == 4 {
            digits[2..].parse().ok()?
        } else {
            0
        };
        if h > 23 || m > 59 {
            return None;
        }
        let id = format!("{}{h:02}:{m:02}", if sign < 0 { '-' } else { '+' });
        return Some((Tz::Offset(sign * (h * 60 + m)), id));
    }
    let ok = s.contains('/')
        && s.split('/').all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        });
    ok.then(|| (Tz::Utc, s.to_string()))
}

// ---------- date-time formatting ----------

/// Formatted output as `(type, value)` parts.
pub(crate) type Parts = Vec<(&'static str, String)>;

impl DtfOpts {
    /// The fields shown, with `dateStyle`/`timeStyle` expanded.
    fn effective(&self) -> Fields {
        if self.date_style.is_none() && self.time_style.is_none() {
            return self.fields;
        }
        let mut f = Fields::default();
        match self.date_style {
            Some(Style::Full) => {
                f.weekday = Some(Text::Long);
                f.month = Some(Month::Text(Text::Long));
                f.day = Some(Num::Numeric);
                f.year = Some(Num::Numeric);
            }
            Some(Style::Long) => {
                f.month = Some(Month::Text(Text::Long));
                f.day = Some(Num::Numeric);
                f.year = Some(Num::Numeric);
            }
            Some(Style::Medium) => {
                f.month = Some(Month::Text(Text::Short));
                f.day = Some(Num::Numeric);
                f.year = Some(Num::Numeric);
            }
            Some(Style::Short) => match self.loc {
                Loc::Us => {
                    f.month = Some(Month::Num(Num::Numeric));
                    f.day = Some(Num::Numeric);
                    f.year = Some(Num::TwoDigit);
                }
                Loc::Gb => {
                    f.month = Some(Month::Num(Num::TwoDigit));
                    f.day = Some(Num::TwoDigit);
                    f.year = Some(Num::Numeric);
                }
            },
            None => {}
        }
        if let Some(ts) = self.time_style {
            f.hour = Some(Num::Numeric);
            f.minute = Some(Num::TwoDigit);
            if ts != Style::Short {
                f.second = Some(Num::TwoDigit);
            }
            f.tz_name = match ts {
                Style::Full => Some(TzName::Long),
                Style::Long => Some(TzName::Short),
                _ => None,
            };
        }
        f
    }

    /// The offset from UTC, in ms, at time value `tv`; `local` is the host's local offset.
    fn offset_ms(&self, local: f64) -> f64 {
        match self.tz {
            Tz::Local => local,
            Tz::Utc => 0.0,
            Tz::Offset(m) => f64::from(m) * 60_000.0,
        }
    }

    /// `FormatDateTimePattern` for finite `tv`; `local` is the host's offset at `tv`.
    pub(crate) fn format_parts(&self, tv: f64, local: f64) -> Parts {
        let off = self.offset_ms(local);
        let c = date::calendar_fields(tv + off);
        let f = self.effective();
        let mut out = Parts::new();
        date_parts(self.loc, &f, &c, &mut out);
        let mut time = Parts::new();
        time_parts(self, &f, &c, off, &mut time);
        if !out.is_empty() && !time.is_empty() {
            let at = match self.date_style {
                Some(s) => matches!(s, Style::Full | Style::Long),
                None => f.month == Some(Month::Text(Text::Long)),
            };
            out.push(("literal", if at { " at " } else { ", " }.into()));
        }
        out.extend(time);
        out
    }

    pub(crate) fn format(&self, tv: f64, local: f64) -> String {
        self.format_parts(tv, local)
            .into_iter()
            .map(|(_, v)| v)
            .collect()
    }
}

fn num_str(n: i64, style: Num) -> String {
    match style {
        Num::Numeric => n.to_string(),
        Num::TwoDigit => format!("{:02}", n.rem_euclid(100)),
    }
}

fn year_str(y: i64, style: Num) -> String {
    match style {
        Num::Numeric => y.to_string(),
        Num::TwoDigit => format!("{:02}", y.rem_euclid(100)),
    }
}

fn text_str(full: &str, style: Text) -> String {
    match style {
        Text::Long => full.to_string(),
        Text::Short => full.chars().take(3).collect(),
        Text::Narrow => full.chars().take(1).collect(),
    }
}

/// Push `parts` separated by `sep`.
fn join(out: &mut Parts, parts: Vec<(&'static str, String)>, sep: &str) {
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            out.push(("literal", sep.to_string()));
        }
        out.push(p);
    }
}

fn date_parts(loc: Loc, f: &Fields, c: &Comp, out: &mut Parts) {
    let wd = f
        .weekday
        .map(|s| ("weekday", text_str(WEEKDAYS[c.weekday as usize], s)));
    let yr = f.year.map(|s| ("year", year_str(c.year, s)));
    match f.month {
        Some(Month::Text(ms)) => {
            let m = ("month", text_str(MONTHS[c.month as usize], ms));
            let d = f.day.map(|s| ("day", num_str(c.day, s)));
            match loc {
                Loc::Us => {
                    // [weekday, ]month[ day][, year]
                    if let Some(w) = wd {
                        out.push(w);
                        out.push(("literal", ", ".into()));
                    }
                    out.push(m);
                    let has_day = d.is_some();
                    if let Some(d) = d {
                        out.push(("literal", " ".into()));
                        out.push(d);
                    }
                    if let Some(y) = yr {
                        out.push(("literal", if has_day { ", " } else { " " }.into()));
                        out.push(y);
                    }
                }
                Loc::Gb => {
                    // [weekday, ][day ]month[ year]
                    if let Some(w) = wd {
                        out.push(w);
                        out.push(("literal", ", ".into()));
                    }
                    let items: Vec<_> = [d, Some(m), yr].into_iter().flatten().collect();
                    join(out, items, " ");
                }
            }
        }
        month => {
            let mut m = month.map(|s| match s {
                Month::Num(n) => n,
                Month::Text(_) => Num::Numeric,
            });
            let mut d = f.day;
            if loc == Loc::Gb {
                // en-GB pads numeric months and days next to other fields: dd/MM/y.
                if m.is_some() && (d.is_some() || f.year.is_some()) {
                    m = Some(Num::TwoDigit);
                }
                if d.is_some() && m.is_some() {
                    d = Some(Num::TwoDigit);
                }
            }
            let m = m.map(|s| ("month", num_str(c.month + 1, s)));
            let d = d.map(|s| ("day", num_str(c.day, s)));
            let items: Vec<_> = match loc {
                Loc::Us => [m, d, yr].into_iter().flatten().collect(),
                Loc::Gb => [d, m, yr].into_iter().flatten().collect(),
            };
            if let Some(w) = wd {
                out.push(w);
                if !items.is_empty() {
                    out.push(("literal", ", ".into()));
                }
            }
            join(out, items, "/");
        }
    }
}

fn time_parts(o: &DtfOpts, f: &Fields, c: &Comp, off: f64, out: &mut Parts) {
    let hc = o.hc.unwrap_or(Hc::H23);
    let twelve = matches!(hc, Hc::H11 | Hc::H12);
    let mut items: Parts = Vec::new();
    if let Some(s) = f.hour {
        let h = match hc {
            Hc::H11 => c.hour % 12,
            Hc::H12 => {
                if c.hour % 12 == 0 {
                    12
                } else {
                    c.hour % 12
                }
            }
            Hc::H23 => c.hour,
            Hc::H24 => {
                if c.hour == 0 {
                    24
                } else {
                    c.hour
                }
            }
        };
        let s = if twelve { s } else { Num::TwoDigit };
        items.push(("hour", num_str(h, s)));
    }
    if let Some(s) = f.minute {
        let s = if f.hour.is_some() { Num::TwoDigit } else { s };
        items.push(("minute", num_str(c.minute, s)));
    }
    if let Some(s) = f.second {
        let s = if f.minute.is_some() { Num::TwoDigit } else { s };
        items.push(("second", num_str(c.second, s)));
    }
    join(out, items, ":");
    if let Some(n) = f.fsd {
        let ms = format!("{:03}", c.ms);
        if !out.is_empty() {
            out.push(("literal", ".".into()));
        }
        out.push(("fractionalSecond", ms[..usize::from(n)].to_string()));
    }
    if f.hour.is_some() && twelve {
        let pm = c.hour >= 12;
        let v = match (o.loc, pm) {
            (Loc::Us, false) => "AM",
            (Loc::Us, true) => "PM",
            (Loc::Gb, false) => "am",
            (Loc::Gb, true) => "pm",
        };
        out.push(("literal", "\u{202F}".into()));
        out.push(("dayPeriod", v.into()));
    }
    if let Some(n) = f.tz_name {
        if !out.is_empty() {
            out.push(("literal", " ".into()));
        }
        out.push(("timeZoneName", tz_name(n, off)));
    }
}

fn tz_name(style: TzName, off: f64) -> String {
    let mins = (off / 60_000.0).round() as i64;
    if mins == 0 {
        return match style {
            TzName::Short => "UTC".into(),
            TzName::Long => "Coordinated Universal Time".into(),
        };
    }
    let sign = if mins < 0 { '-' } else { '+' };
    let (h, m) = (mins.abs() / 60, mins.abs() % 60);
    match style {
        TzName::Short if m == 0 => format!("GMT{sign}{h}"),
        TzName::Short => format!("GMT{sign}{h}:{m:02}"),
        TzName::Long => format!("GMT{sign}{h:02}:{m:02}"),
    }
}

// ---------- Intl.DateTimeFormat ----------

fn dtf_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let fallback = rt
        .native_data(ci.callee)
        .as_object()
        .unwrap_or(rt.intr.object_proto);
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let locales = rt.arg(ci, 0);
    let options = rt.arg(ci, 1);
    let opts = create_dtf(rt, locales, options, Required::Any, Defaults::Date)?;
    let o = rt.alloc_obj(
        Some(proto),
        ObjClass::Intl(Box::new(IntlObj {
            kind: IntlKind::DateTime(opts),
            bound: None,
        })),
    );
    Ok(Value::object(o))
}

fn this_dtf(rt: &mut Runtime, v: Value) -> JsResult<DtfOpts> {
    match v.as_object().and_then(|o| rt.heap.obj(o)).map(|o| &o.class) {
        Some(ObjClass::Intl(i)) => match &i.kind {
            IntlKind::DateTime(d) => Ok(d.clone()),
            IntlKind::Number(_) => Err(rt.type_error("this is not an Intl.DateTimeFormat")),
        },
        _ => Err(rt.type_error("this is not an Intl.DateTimeFormat")),
    }
}

/// The time value a `format(date)` argument stands for.
fn date_arg(rt: &mut Runtime, v: Value) -> JsResult<f64> {
    let t = if v.is_undefined() {
        rt.date_host.now_ms().floor()
    } else {
        rt.to_number(v)?
    };
    let t = date::time_clip(t);
    if t.is_nan() {
        return Err(rt.range_error("Invalid time value"));
    }
    Ok(t)
}

fn format_with(rt: &mut Runtime, o: &DtfOpts, t: f64) -> Parts {
    let local = rt.local_offset(t);
    o.format_parts(t, local)
}

fn dtf_format_getter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    this_dtf(rt, ci.this)?;
    bound_format(rt, ci.this, dtf_bound_format)
}

/// `[[BoundFormat]]`, made on first use.
fn bound_format(rt: &mut Runtime, this: Value, f: NativeFn) -> JsResult<Value> {
    let o = this.as_object().expect("checked by caller");
    if let Some(ObjClass::Intl(i)) = rt.heap.obj(o).map(|x| &x.class)
        && let Some(b) = i.bound
    {
        return Ok(Value::object(b));
    }
    let b = rt.native_with_data("", 1, f, this);
    if let Some(ObjClass::Intl(i)) = rt.heap.obj_mut(o).map(|x| &mut x.class) {
        i.bound = Some(b);
    }
    Ok(Value::object(b))
}

fn dtf_bound_format(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let d = rt.native_data(ci.callee);
    let opts = this_dtf(rt, d)?;
    let v = rt.arg(ci, 0);
    let t = date_arg(rt, v)?;
    let local = rt.local_offset(t);
    let s = opts.format(t, local);
    Ok(rt.new_str(&s))
}

fn parts_array(rt: &mut Runtime, parts: Parts) -> JsResult<Value> {
    let mut items = Vec::with_capacity(parts.len());
    let tk = rt.key("type");
    let vk = rt.key("value");
    for (t, v) in parts {
        let o = rt.new_object();
        let tv = rt.new_str(t);
        rt.create_data_property_or_throw(o, tk, tv)?;
        let vv = rt.new_str(&v);
        rt.create_data_property_or_throw(o, vk, vv)?;
        items.push(Value::object(o));
    }
    Ok(Value::object(rt.new_array(items)))
}

fn dtf_format_to_parts(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let opts = this_dtf(rt, ci.this)?;
    let v = rt.arg(ci, 0);
    let t = date_arg(rt, v)?;
    let parts = format_with(rt, &opts, t);
    parts_array(rt, parts)
}

/// Data properties for `resolvedOptions`, in order.
fn object_of(rt: &mut Runtime, props: Vec<(&str, Value)>) -> JsResult<Value> {
    let o = rt.new_object();
    for (k, v) in props {
        let key = rt.key(k);
        rt.create_data_property_or_throw(o, key, v)?;
    }
    Ok(Value::object(o))
}

fn dtf_resolved_options(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = this_dtf(rt, ci.this)?;
    let mut props: Vec<(&str, Value)> = vec![
        ("locale", rt.new_str(&o.locale)),
        ("calendar", rt.new_str("gregory")),
        ("numberingSystem", rt.new_str("latn")),
        ("timeZone", rt.new_str(&o.tz_id)),
    ];
    if let Some(hc) = o.hc {
        let s = match hc {
            Hc::H11 => "h11",
            Hc::H12 => "h12",
            Hc::H23 => "h23",
            Hc::H24 => "h24",
        };
        props.push(("hourCycle", rt.new_str(s)));
        props.push(("hour12", Value::bool(matches!(hc, Hc::H11 | Hc::H12))));
    }
    if o.date_style.is_none() && o.time_style.is_none() {
        let f = o.fields;
        let text = |t: Text| TEXT[t as usize];
        let num = |n: Num| NUM[n as usize];
        let mut strs: Vec<(&str, &str)> = Vec::new();
        if let Some(w) = f.weekday {
            strs.push(("weekday", text(w)));
        }
        if let Some(y) = f.year {
            strs.push(("year", num(y)));
        }
        if let Some(m) = f.month {
            strs.push((
                "month",
                match m {
                    Month::Num(n) => num(n),
                    Month::Text(t) => text(t),
                },
            ));
        }
        if let Some(d) = f.day {
            strs.push(("day", num(d)));
        }
        // Hours, minutes and seconds next to each other are 2-digit in the patterns.
        if let Some(h) = f.hour {
            let h = if o.hc.is_some_and(|hc| matches!(hc, Hc::H23 | Hc::H24)) {
                Num::TwoDigit
            } else {
                h
            };
            strs.push(("hour", num(h)));
        }
        if let Some(m) = f.minute {
            strs.push((
                "minute",
                num(if f.hour.is_some() { Num::TwoDigit } else { m }),
            ));
        }
        if let Some(s) = f.second {
            strs.push((
                "second",
                num(if f.minute.is_some() { Num::TwoDigit } else { s }),
            ));
        }
        for (k, v) in strs {
            props.push((k, rt.new_str(v)));
        }
        if let Some(n) = f.fsd {
            props.push(("fractionalSecondDigits", Value::number(f64::from(n))));
        }
        if let Some(n) = f.tz_name {
            let s = if n == TzName::Short { "short" } else { "long" };
            props.push(("timeZoneName", rt.new_str(s)));
        }
    }
    if let Some(s) = o.date_style {
        props.push(("dateStyle", rt.new_str(STYLES[s as usize])));
    }
    if let Some(s) = o.time_style {
        props.push(("timeStyle", rt.new_str(STYLES[s as usize])));
    }
    object_of(rt, props)
}

/// `Date.prototype.toLocaleString` and friends: `tv` formatted with `(locales, options)`.
pub(crate) fn date_to_locale_string(
    rt: &mut Runtime,
    ci: &CallInfo,
    tv: f64,
    required: Required,
    defaults: Defaults,
) -> JsResult<Value> {
    if tv.is_nan() {
        return Ok(rt.new_str("Invalid Date"));
    }
    let locales = rt.arg(ci, 0);
    let options = rt.arg(ci, 1);
    let opts = create_dtf(rt, locales, options, required, defaults)?;
    let local = rt.local_offset(tv);
    let s = opts.format(tv, local);
    Ok(rt.new_str(&s))
}

// ---------- Intl.NumberFormat ----------

/// `CreateNumberFormat` (decimal, percent and currency styles).
pub(crate) fn create_nf(rt: &mut Runtime, locales: Value, options: Value) -> JsResult<NfOpts> {
    let (locale, _) = resolve_locale(rt, locales)?;
    let o = options_obj(rt, options)?;
    opt_str(rt, o, "localeMatcher", &["lookup", "best fit"])?;
    opt_string(rt, o, "numberingSystem")?;
    let style = match opt_str(rt, o, "style", &["decimal", "percent", "currency", "unit"])? {
        None | Some(0) => NfStyle::Decimal,
        Some(1) => NfStyle::Percent,
        Some(2) => NfStyle::Currency,
        // Units show as plain numbers.
        _ => NfStyle::Decimal,
    };
    let currency = opt_string(rt, o, "currency")?;
    if let Some(c) = &currency
        && !(c.len() == 3 && c.chars().all(|ch| ch.is_ascii_alphabetic()))
    {
        return Err(rt.range_error(&format!("Invalid currency code : {c}")));
    }
    let currency = currency.map(|c| c.to_ascii_uppercase());
    if style == NfStyle::Currency && currency.is_none() {
        return Err(rt.type_error("Currency code is required with currency style."));
    }
    let cur_display = match opt_str(
        rt,
        o,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
    )? {
        Some(0) => CurDisplay::Code,
        Some(2) => CurDisplay::NarrowSymbol,
        Some(3) => CurDisplay::Name,
        _ => CurDisplay::Symbol,
    };
    opt_str(rt, o, "currencySign", &["standard", "accounting"])?;
    opt_string(rt, o, "unit")?;
    opt_str(rt, o, "unitDisplay", &["short", "narrow", "long"])?;
    opt_str(
        rt,
        o,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )?;
    let cur_digits = match currency.as_deref() {
        Some("JPY" | "KRW" | "VND" | "CLP" | "ISK" | "HUF" | "TWD") => 0,
        _ => 2,
    };
    let (mnfd_default, mxfd_default) = match style {
        NfStyle::Decimal => (0, 3),
        NfStyle::Percent => (0, 0),
        NfStyle::Currency => (cur_digits, cur_digits),
    };
    let min_int = opt_num(rt, o, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
    let mnfd = opt_num(rt, o, "minimumFractionDigits", 0, 100)?;
    let mxfd = opt_num(rt, o, "maximumFractionDigits", 0, 100)?;
    let mnsd = opt_num(rt, o, "minimumSignificantDigits", 1, 21)?;
    let mxsd = opt_num(rt, o, "maximumSignificantDigits", 1, 21)?;
    let sig = if mnsd.is_some() || mxsd.is_some() {
        let lo = mnsd.unwrap_or(1);
        let hi = mxsd.unwrap_or(21);
        if lo > hi {
            return Err(rt.range_error("maximumSignificantDigits value is out of range."));
        }
        Some((lo, hi))
    } else {
        None
    };
    let (min_frac, max_frac) = match (mnfd, mxfd) {
        (None, None) => (mnfd_default, mxfd_default),
        (Some(a), None) => (a, a.max(mxfd_default)),
        (None, Some(b)) => (mnfd_default.min(b), b),
        (Some(a), Some(b)) => {
            if a > b {
                return Err(rt.range_error("maximumFractionDigits value is out of range."));
            }
            (a, b)
        }
    };
    let grouping = match o {
        None => true,
        Some(obj) => {
            let k = rt.key("useGrouping");
            let v = rt.get(obj, k)?;
            if v.is_undefined() {
                true
            } else if let Some(s) = v.as_string() {
                let s = rt.rust_string(s);
                s != "false" && !s.is_empty()
            } else {
                rt.to_boolean(v)
            }
        }
    };
    opt_str(
        rt,
        o,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
    )?;
    Ok(NfOpts {
        locale,
        style,
        currency,
        cur_display,
        min_int,
        min_frac,
        max_frac,
        sig,
        grouping,
    })
}

fn currency_symbol(code: &str, d: CurDisplay) -> String {
    if d == CurDisplay::Code || d == CurDisplay::Name {
        return format!("{code}\u{a0}");
    }
    match code {
        "USD" => "$".into(),
        "EUR" => "€".into(),
        "GBP" => "£".into(),
        "JPY" => "¥".into(),
        "INR" => "₹".into(),
        "KRW" => "₩".into(),
        "VND" => "₫".into(),
        "CNY" => "CN¥".into(),
        "CAD" if d == CurDisplay::NarrowSymbol => "$".into(),
        "AUD" if d == CurDisplay::NarrowSymbol => "$".into(),
        "CAD" => "CA$".into(),
        "AUD" => "A$".into(),
        _ => format!("{code}\u{a0}"),
    }
}

/// Digits of `|x|` rounded per the options: integer and fraction digit strings.
fn round_digits(x: f64, o: &NfOpts) -> (String, String) {
    let ax = x.abs();
    let s = if let Some((min_sd, max_sd)) = o.sig {
        let s = if ax == 0.0 {
            "0".to_string()
        } else {
            let e = ax.log10().floor() as i32;
            let frac = i32::try_from(max_sd).unwrap_or(21) - 1 - e;
            if frac >= 0 {
                crate::vm::numconv::to_fixed(ax, frac as u32)
            } else {
                let scale = 10f64.powi(-frac);
                let r = (ax / scale).round() * scale;
                crate::vm::numconv::to_fixed(r, 0)
            }
        };
        // Trim trailing fraction zeros down to the minimum significant digits.
        let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
        let int_sig = int.trim_start_matches('0').len() as u32;
        let mut frac = frac.to_string();
        while frac.ends_with('0') {
            let sig = if int_sig > 0 {
                int_sig + frac.len() as u32
            } else {
                frac.trim_start_matches('0').len() as u32
            };
            if sig <= min_sd {
                break;
            }
            frac.pop();
        }
        return (int.to_string(), frac);
    } else {
        crate::vm::numconv::to_fixed(ax, o.max_frac)
    };
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut frac = frac.to_string();
    while frac.len() as u32 > o.min_frac && frac.ends_with('0') {
        frac.pop();
    }
    (int.to_string(), frac)
}

impl NfOpts {
    pub(crate) fn format_parts(&self, x: f64) -> Parts {
        let mut out = Parts::new();
        let x = if self.style == NfStyle::Percent {
            x * 100.0
        } else {
            x
        };
        if x.is_sign_negative() && !x.is_nan() {
            out.push(("minusSign", "-".into()));
        }
        if self.style == NfStyle::Currency
            && let Some(c) = &self.currency
        {
            let sym = currency_symbol(c, self.cur_display);
            if let Some(code) = sym.strip_suffix('\u{a0}') {
                out.push(("currency", code.into()));
                out.push(("literal", "\u{a0}".into()));
            } else {
                out.push(("currency", sym));
            }
        }
        if x.is_nan() {
            out.push(("nan", "NaN".into()));
        } else if x.is_infinite() {
            out.push(("infinity", "∞".into()));
        } else {
            let (mut int, frac) = round_digits(x, self);
            while (int.len() as u32) < self.min_int {
                int.insert(0, '0');
            }
            if self.grouping && int.len() > 3 {
                let first = int.len() % 3;
                let mut groups: Vec<&str> = Vec::new();
                if first > 0 {
                    groups.push(&int[..first]);
                }
                let mut i = first;
                while i < int.len() {
                    groups.push(&int[i..i + 3]);
                    i += 3;
                }
                for (k, g) in groups.iter().enumerate() {
                    if k > 0 {
                        out.push(("group", ",".into()));
                    }
                    out.push(("integer", (*g).to_string()));
                }
            } else {
                out.push(("integer", int));
            }
            if !frac.is_empty() {
                out.push(("decimal", ".".into()));
                out.push(("fraction", frac));
            }
        }
        if self.style == NfStyle::Percent {
            out.push(("percentSign", "%".into()));
        }
        out
    }

    pub(crate) fn format(&self, x: f64) -> String {
        self.format_parts(x).into_iter().map(|(_, v)| v).collect()
    }
}

fn nf_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let fallback = rt
        .native_data(ci.callee)
        .as_object()
        .unwrap_or(rt.intr.object_proto);
    let proto = rt.proto_from_ctor(ci.new_target, fallback)?;
    let locales = rt.arg(ci, 0);
    let options = rt.arg(ci, 1);
    let opts = create_nf(rt, locales, options)?;
    let o = rt.alloc_obj(
        Some(proto),
        ObjClass::Intl(Box::new(IntlObj {
            kind: IntlKind::Number(opts),
            bound: None,
        })),
    );
    Ok(Value::object(o))
}

fn this_nf(rt: &mut Runtime, v: Value) -> JsResult<NfOpts> {
    match v.as_object().and_then(|o| rt.heap.obj(o)).map(|o| &o.class) {
        Some(ObjClass::Intl(i)) => match &i.kind {
            IntlKind::Number(n) => Ok(n.clone()),
            IntlKind::DateTime(_) => Err(rt.type_error("this is not an Intl.NumberFormat")),
        },
        _ => Err(rt.type_error("this is not an Intl.NumberFormat")),
    }
}

fn nf_format_getter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    this_nf(rt, ci.this)?;
    bound_format(rt, ci.this, nf_bound_format)
}

fn nf_bound_format(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let d = rt.native_data(ci.callee);
    let opts = this_nf(rt, d)?;
    let v = rt.arg(ci, 0);
    let x = rt.to_number(v)?;
    let s = opts.format(x);
    Ok(rt.new_str(&s))
}

fn nf_format_to_parts(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let opts = this_nf(rt, ci.this)?;
    let v = rt.arg(ci, 0);
    let x = rt.to_number(v)?;
    let parts = opts.format_parts(x);
    parts_array(rt, parts)
}

fn nf_resolved_options(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = this_nf(rt, ci.this)?;
    let style = match o.style {
        NfStyle::Decimal => "decimal",
        NfStyle::Percent => "percent",
        NfStyle::Currency => "currency",
    };
    let mut props: Vec<(&str, Value)> = vec![
        ("locale", rt.new_str(&o.locale)),
        ("numberingSystem", rt.new_str("latn")),
        ("style", rt.new_str(style)),
    ];
    if let Some(c) = &o.currency
        && o.style == NfStyle::Currency
    {
        props.push(("currency", rt.new_str(c)));
        let d = match o.cur_display {
            CurDisplay::Symbol => "symbol",
            CurDisplay::NarrowSymbol => "narrowSymbol",
            CurDisplay::Code => "code",
            CurDisplay::Name => "name",
        };
        props.push(("currencyDisplay", rt.new_str(d)));
        props.push(("currencySign", rt.new_str("standard")));
    }
    props.push(("minimumIntegerDigits", Value::number(f64::from(o.min_int))));
    if let Some((lo, hi)) = o.sig {
        props.push(("minimumSignificantDigits", Value::number(f64::from(lo))));
        props.push(("maximumSignificantDigits", Value::number(f64::from(hi))));
    } else {
        props.push((
            "minimumFractionDigits",
            Value::number(f64::from(o.min_frac)),
        ));
        props.push((
            "maximumFractionDigits",
            Value::number(f64::from(o.max_frac)),
        ));
    }
    let g = if o.grouping {
        rt.new_str("auto")
    } else {
        Value::bool(false)
    };
    props.push(("useGrouping", g));
    props.push(("notation", rt.new_str("standard")));
    props.push(("signDisplay", rt.new_str("auto")));
    props.push(("roundingMode", rt.new_str("halfExpand")));
    object_of(rt, props)
}

/// `Number.prototype.toLocaleString(locales, options)` for `x`.
pub(crate) fn number_to_locale_string(rt: &mut Runtime, ci: &CallInfo, x: f64) -> JsResult<Value> {
    let locales = rt.arg(ci, 0);
    let options = rt.arg(ci, 1);
    let opts = create_nf(rt, locales, options)?;
    let s = opts.format(x);
    Ok(rt.new_str(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dtf(loc: Loc, f: Fields) -> DtfOpts {
        let hc = f
            .hour
            .map(|_| if loc == Loc::Us { Hc::H12 } else { Hc::H23 });
        DtfOpts {
            locale: String::new(),
            loc,
            tz: Tz::Utc,
            tz_id: "UTC".into(),
            hc,
            fields: f,
            date_style: None,
            time_style: None,
        }
    }

    #[test]
    fn tags() {
        assert_eq!(canonical_tag("EN-gb").as_deref(), Some("en-GB"));
        assert_eq!(canonical_tag("zh-hant-tw").as_deref(), Some("zh-Hant-TW"));
        assert_eq!(canonical_tag("en-u-hc-h23").as_deref(), Some("en-u-hc-h23"));
        assert_eq!(canonical_tag(""), None);
        assert_eq!(canonical_tag("en_US"), None);
        assert_eq!(lookup("en-GB").map(|x| x.1), Some(Loc::Gb));
        assert_eq!(
            lookup("en-US-u-ca-gregory").map(|x| x.0),
            Some("en-US".into())
        );
        assert_eq!(lookup("de-DE"), None);
    }

    #[test]
    fn long_dates() {
        // 2026-12-03T10:00:00Z, a Thursday.
        let t = 1_796_292_000_000.0;
        let f = Fields {
            day: Some(Num::Numeric),
            month: Some(Month::Text(Text::Long)),
            year: Some(Num::Numeric),
            ..Fields::default()
        };
        assert_eq!(dtf(Loc::Gb, f).format(t, 0.0), "3 December 2026");
        assert_eq!(dtf(Loc::Us, f).format(t, 0.0), "December 3, 2026");
        let numeric = Fields {
            day: Some(Num::Numeric),
            month: Some(Month::Num(Num::Numeric)),
            year: Some(Num::Numeric),
            ..Fields::default()
        };
        assert_eq!(dtf(Loc::Gb, numeric).format(t, 0.0), "03/12/2026");
        assert_eq!(dtf(Loc::Us, numeric).format(t, 0.0), "12/3/2026");
    }

    #[test]
    fn numbers() {
        let mut o = NfOpts {
            locale: "en-US".into(),
            style: NfStyle::Decimal,
            currency: None,
            cur_display: CurDisplay::Symbol,
            min_int: 1,
            min_frac: 0,
            max_frac: 3,
            sig: None,
            grouping: true,
        };
        assert_eq!(o.format(1234567.891), "1,234,567.891");
        assert_eq!(o.format(0.12345), "0.123");
        assert_eq!(o.format(-0.0), "-0");
        assert_eq!(o.format(f64::INFINITY), "∞");
        o.max_frac = 1;
        assert_eq!(o.format(12.54), "12.5");
        o.sig = Some((1, 2));
        assert_eq!(o.format(123456.0), "120,000");
        assert_eq!(o.format(0.0012345), "0.0012");
    }
}
