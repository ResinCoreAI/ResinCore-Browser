//! `Date` (ECMA-262 §21.4) and its Annex B methods. Time values are `f64` milliseconds
//! since the epoch. The clock and the local time zone come from a [`DateHost`]; the default
//! reads the system clock and uses the process's local time zone ([`super::tz`], UTC until
//! the embedder sets one).

use crate::vm::heap::{CONFIGURABLE, ObjClass, PropKey};
use crate::vm::interp::{CallInfo, NativeFn};
use crate::vm::ops::Hint;
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::Value;

use super::intl;

/// The clock and time zone `Date` uses.
pub trait DateHost {
    /// Milliseconds since the epoch (the embedder may coarsen it).
    fn now_ms(&self) -> f64;
    /// Offset of local time from UTC at UTC time `t_ms`, in milliseconds (`LocalTZA`).
    fn local_offset_ms(&self, _t_ms: f64) -> f64 {
        0.0
    }
    /// The IANA name of the local time zone (`Intl.DateTimeFormat` `timeZone`).
    fn time_zone_name(&self) -> String {
        "UTC".into()
    }
}

/// System clock and the process's local time zone ([`super::tz::set_local_time_zone`]).
pub struct SystemDateHost;

impl DateHost for SystemDateHost {
    fn now_ms(&self) -> f64 {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_millis() as f64,
            Err(e) => -(e.duration().as_millis() as f64),
        }
    }

    fn local_offset_ms(&self, t_ms: f64) -> f64 {
        super::tz::with_local_time_zone(|tz| tz.offset_ms(t_ms))
    }

    fn time_zone_name(&self) -> String {
        super::tz::with_local_time_zone(|tz| tz.name().to_owned())
    }
}

const MS_PER_DAY: f64 = 86_400_000.0;
const MS_PER_HOUR: f64 = 3_600_000.0;
const MS_PER_MINUTE: f64 = 60_000.0;
const MS_PER_SECOND: f64 = 1000.0;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn day(t: f64) -> f64 {
    (t / MS_PER_DAY).floor()
}

fn time_within_day(t: f64) -> f64 {
    t.rem_euclid(MS_PER_DAY) + 0.0
}

fn day_from_year(y: f64) -> f64 {
    365.0 * (y - 1970.0) + ((y - 1969.0) / 4.0).floor() - ((y - 1901.0) / 100.0).floor()
        + ((y - 1601.0) / 400.0).floor()
}

fn is_leap(y: f64) -> bool {
    (y % 4.0 == 0.0 && y % 100.0 != 0.0) || y % 400.0 == 0.0
}

fn year_from_time(t: f64) -> f64 {
    let mut y = (t / (365.2425 * MS_PER_DAY)).floor() + 1970.0;
    while day_from_year(y) * MS_PER_DAY > t {
        y -= 1.0;
    }
    while day_from_year(y + 1.0) * MS_PER_DAY <= t {
        y += 1.0;
    }
    y
}

/// Day of the year at which month `m` (0-11) starts.
fn month_start(m: usize, leap: bool) -> f64 {
    const START: [u16; 13] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365];
    f64::from(START[m]) + if leap && m >= 2 { 1.0 } else { 0.0 }
}

fn month_and_date(t: f64) -> (f64, f64) {
    let y = year_from_time(t);
    let d = day(t) - day_from_year(y);
    let leap = is_leap(y);
    let mut m = 0;
    while m < 11 && d >= month_start(m + 1, leap) {
        m += 1;
    }
    (m as f64, d - month_start(m, leap) + 1.0)
}

fn week_day(t: f64) -> f64 {
    (day(t) + 4.0).rem_euclid(7.0) + 0.0
}

fn hour(t: f64) -> f64 {
    (t / MS_PER_HOUR).floor().rem_euclid(24.0) + 0.0
}

fn minute(t: f64) -> f64 {
    (t / MS_PER_MINUTE).floor().rem_euclid(60.0) + 0.0
}

fn second(t: f64) -> f64 {
    (t / MS_PER_SECOND).floor().rem_euclid(60.0) + 0.0
}

fn ms(t: f64) -> f64 {
    t.rem_euclid(MS_PER_SECOND) + 0.0
}

fn to_int(x: f64) -> f64 {
    if x.is_nan() { 0.0 } else { x.trunc() + 0.0 }
}

fn make_time(h: f64, m: f64, s: f64, milli: f64) -> f64 {
    if !(h.is_finite() && m.is_finite() && s.is_finite() && milli.is_finite()) {
        return f64::NAN;
    }
    to_int(h) * MS_PER_HOUR + to_int(m) * MS_PER_MINUTE + to_int(s) * MS_PER_SECOND + to_int(milli)
}

fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !(year.is_finite() && month.is_finite() && date.is_finite()) {
        return f64::NAN;
    }
    let (y, m, dt) = (to_int(year), to_int(month), to_int(date));
    let ym = y + (m / 12.0).floor();
    if !ym.is_finite() || ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    let mn = m.rem_euclid(12.0) as usize;
    day_from_year(ym) + month_start(mn, is_leap(ym)) + dt - 1.0
}

fn make_date(day: f64, time: f64) -> f64 {
    if !(day.is_finite() && time.is_finite()) {
        return f64::NAN;
    }
    let tv = day * MS_PER_DAY + time;
    if tv.is_finite() { tv } else { f64::NAN }
}

pub(crate) fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 {
        return f64::NAN;
    }
    to_int(t)
}

/// `MakeFullYear`.
fn make_full_year(y: f64) -> f64 {
    if y.is_nan() {
        return f64::NAN;
    }
    let i = to_int(y);
    if (0.0..=99.0).contains(&i) {
        1900.0 + i
    } else {
        y
    }
}

/// The calendar fields of a (local or UTC) time value.
pub(crate) struct Comp {
    pub(crate) year: i64,
    /// 0-11.
    pub(crate) month: i64,
    pub(crate) day: i64,
    /// 0 = Sunday.
    pub(crate) weekday: i64,
    pub(crate) hour: i64,
    pub(crate) minute: i64,
    pub(crate) second: i64,
    pub(crate) ms: i64,
}

/// The fields of finite time value `t`.
pub(crate) fn calendar_fields(t: f64) -> Comp {
    let (m, d) = month_and_date(t);
    Comp {
        year: year_from_time(t) as i64,
        month: m as i64,
        day: d as i64,
        weekday: week_day(t) as i64,
        hour: hour(t) as i64,
        minute: minute(t) as i64,
        second: second(t) as i64,
        ms: ms(t) as i64,
    }
}

impl Runtime {
    pub(crate) fn local_offset(&self, t: f64) -> f64 {
        if t.is_finite() {
            self.date_host.local_offset_ms(t)
        } else {
            0.0
        }
    }

    fn local_time(&self, t: f64) -> f64 {
        t + self.local_offset(t)
    }

    fn utc(&self, t: f64) -> f64 {
        if !t.is_finite() {
            return f64::NAN;
        }
        t - self.local_offset(t - self.local_offset(t))
    }

    fn now_tv(&self) -> f64 {
        time_clip(self.date_host.now_ms().floor())
    }
}

pub(crate) fn init(rt: &mut Runtime) {
    let dp = rt.intr.date_proto;
    let c = rt.make_ctor("Date", 7, date_ctor, dp);
    rt.set_global_prop("Date", Value::object(c));
    rt.define_method(c, "now", 0, now);
    rt.define_method(c, "parse", 1, parse);
    rt.define_method(c, "UTC", 7, utc_fn);
    let methods: [(&str, u32, NativeFn); 46] = [
        ("getDate", 0, get_date),
        ("getDay", 0, get_day),
        ("getFullYear", 0, get_full_year),
        ("getHours", 0, get_hours),
        ("getMilliseconds", 0, get_milliseconds),
        ("getMinutes", 0, get_minutes),
        ("getMonth", 0, get_month),
        ("getSeconds", 0, get_seconds),
        ("getTime", 0, get_time),
        ("getTimezoneOffset", 0, get_timezone_offset),
        ("getUTCDate", 0, get_utc_date),
        ("getUTCDay", 0, get_utc_day),
        ("getUTCFullYear", 0, get_utc_full_year),
        ("getUTCHours", 0, get_utc_hours),
        ("getUTCMilliseconds", 0, get_utc_milliseconds),
        ("getUTCMinutes", 0, get_utc_minutes),
        ("getUTCMonth", 0, get_utc_month),
        ("getUTCSeconds", 0, get_utc_seconds),
        ("getYear", 0, get_year),
        ("setDate", 1, set_date),
        ("setFullYear", 3, set_full_year),
        ("setHours", 4, set_hours),
        ("setMilliseconds", 1, set_milliseconds),
        ("setMinutes", 3, set_minutes),
        ("setMonth", 2, set_month),
        ("setSeconds", 2, set_seconds),
        ("setTime", 1, set_time),
        ("setUTCDate", 1, set_utc_date),
        ("setUTCFullYear", 3, set_utc_full_year),
        ("setUTCHours", 4, set_utc_hours),
        ("setUTCMilliseconds", 1, set_utc_milliseconds),
        ("setUTCMinutes", 3, set_utc_minutes),
        ("setUTCMonth", 2, set_utc_month),
        ("setUTCSeconds", 2, set_utc_seconds),
        ("setYear", 1, set_year),
        ("toDateString", 0, to_date_string),
        ("toISOString", 0, to_iso_string),
        ("toJSON", 1, to_json),
        ("toLocaleDateString", 0, to_locale_date_string),
        ("toLocaleString", 0, to_locale_string),
        ("toLocaleTimeString", 0, to_locale_time_string),
        ("toString", 0, to_string),
        ("toTimeString", 0, to_time_string),
        ("toUTCString", 0, to_utc_string),
        ("valueOf", 0, get_time),
        ("toGMTString", 0, to_utc_string),
    ];
    for (name, len, f) in methods {
        rt.define_method(dp, name, len, f);
    }
    // Annex B: `toGMTString` is the same function object as `toUTCString`.
    let uk = rt.key("toUTCString");
    if let Ok(f) = rt.get(dp, uk) {
        rt.put_str(dp, "toGMTString", f, crate::vm::heap::WC);
    }
    let tp = rt.names.sym_to_primitive;
    let f = rt.native_fn("[Symbol.toPrimitive]", 1, to_primitive, false);
    rt.put(dp, PropKey::Sym(tp), Value::object(f), CONFIGURABLE);
}

fn this_tv(rt: &mut Runtime, ci: &CallInfo) -> JsResult<f64> {
    match ci
        .this
        .as_object()
        .and_then(|o| rt.heap.obj(o))
        .map(|o| &o.class)
    {
        Some(ObjClass::Date(t)) => Ok(*t),
        _ => Err(rt.type_error("this is not a Date object.")),
    }
}

fn set_tv(rt: &mut Runtime, ci: &CallInfo, t: f64) -> Value {
    if let Some(o) = ci.this.as_object().and_then(|o| rt.heap.obj_mut(o))
        && let ObjClass::Date(tv) = &mut o.class
    {
        *tv = t;
    }
    Value::number(t)
}

fn date_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        let t = rt.now_tv();
        let s = date_to_string(rt, t);
        return Ok(rt.new_str(&s));
    }
    let n = ci.argc;
    let tv = if n == 0 {
        rt.now_tv()
    } else if n == 1 {
        let v = rt.arg(ci, 0);
        let date_value = match v.as_object().and_then(|o| rt.heap.obj(o)).map(|o| &o.class) {
            Some(ObjClass::Date(t)) => Some(*t),
            _ => None,
        };
        match date_value {
            Some(t) => t,
            None => {
                let p = rt.to_primitive(v, Hint::Default)?;
                if let Some(s) = p.as_string() {
                    let u = rt.heap.str_units(s).to_vec();
                    parse_date(rt, &u)
                } else {
                    rt.to_number(p)?
                }
            }
        }
    } else {
        let parts = components(rt, ci, 7)?;
        let yr = make_full_year(parts[0]);
        let d = make_date(
            make_day(yr, parts[1], parts[2]),
            make_time(parts[3], parts[4], parts[5], parts[6]),
        );
        rt.utc(d)
    };
    let tv = time_clip(tv);
    let dp = rt.intr.date_proto;
    let proto = rt.proto_from_ctor(ci.new_target, dp)?;
    let o = rt.alloc_obj(Some(proto), ObjClass::Date(tv));
    Ok(Value::object(o))
}

/// Year, month and the optional parts of `new Date(y, m, …)` / `Date.UTC` (defaults: date
/// 1, the rest 0); only the arguments present are converted.
fn components(rt: &mut Runtime, ci: &CallInfo, max: usize) -> JsResult<[f64; 7]> {
    let mut out = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, slot) in out.iter_mut().enumerate().take(max) {
        if i < ci.argc {
            let v = rt.arg(ci, i);
            *slot = rt.to_number(v)?;
        }
    }
    Ok(out)
}

fn now(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::number(rt.now_tv()))
}

fn parse(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let u = rt.to_units(v)?;
    Ok(Value::number(time_clip(parse_date(rt, &u))))
}

fn utc_fn(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let parts = components(rt, ci, 7)?;
    let yr = make_full_year(parts[0]);
    Ok(Value::number(time_clip(make_date(
        make_day(yr, parts[1], parts[2]),
        make_time(parts[3], parts[4], parts[5], parts[6]),
    ))))
}

// ----- getters -----

fn getter(rt: &mut Runtime, ci: &CallInfo, local: bool, f: fn(f64) -> f64) -> JsResult<Value> {
    let t = this_tv(rt, ci)?;
    if t.is_nan() {
        return Ok(Value::number(f64::NAN));
    }
    let t = if local { rt.local_time(t) } else { t };
    Ok(Value::number(f(t)))
}

fn date_of(t: f64) -> f64 {
    month_and_date(t).1
}

fn month_of(t: f64) -> f64 {
    month_and_date(t).0
}

fn get_date(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, date_of)
}
fn get_day(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, week_day)
}
fn get_full_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, year_from_time)
}
fn get_hours(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, hour)
}
fn get_milliseconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, ms)
}
fn get_minutes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, minute)
}
fn get_month(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, month_of)
}
fn get_seconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, second)
}
fn get_time(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, |t| t)
}
fn get_utc_date(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, date_of)
}
fn get_utc_day(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, week_day)
}
fn get_utc_full_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, year_from_time)
}
fn get_utc_hours(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, hour)
}
fn get_utc_milliseconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, ms)
}
fn get_utc_minutes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, minute)
}
fn get_utc_month(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, month_of)
}
fn get_utc_seconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, false, second)
}
fn get_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    getter(rt, ci, true, |t| year_from_time(t) - 1900.0)
}

fn get_timezone_offset(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let t = this_tv(rt, ci)?;
    if t.is_nan() {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::number((t - rt.local_time(t)) / MS_PER_MINUTE))
}

// ----- setters -----

/// Arguments `0..n` converted with `ToNumber` (`None` when absent).
fn nums(rt: &mut Runtime, ci: &CallInfo, n: usize) -> JsResult<[Option<f64>; 4]> {
    let mut out = [None; 4];
    for (i, slot) in out.iter_mut().enumerate().take(n) {
        if i < ci.argc || i == 0 {
            let v = rt.arg(ci, i);
            *slot = Some(rt.to_number(v)?);
        }
    }
    Ok(out)
}

fn finish(rt: &mut Runtime, ci: &CallInfo, local: bool, date: f64) -> Value {
    let u = if local { rt.utc(date) } else { date };
    set_tv(rt, ci, time_clip(u))
}

/// `setHours`/`setMinutes`/`setSeconds`/`setMilliseconds` and UTC forms: `first` is the
/// index (0 = hours … 3 = ms) of the first argument.
fn set_time_parts(rt: &mut Runtime, ci: &CallInfo, local: bool, first: usize) -> JsResult<Value> {
    let t = this_tv(rt, ci)?;
    let a = nums(rt, ci, 4 - first)?;
    if t.is_nan() {
        return Ok(Value::number(f64::NAN));
    }
    let t = if local { rt.local_time(t) } else { t };
    let mut parts = [hour(t), minute(t), second(t), ms(t)];
    for (k, v) in a.iter().enumerate().take(4 - first) {
        if let Some(v) = v {
            parts[first + k] = *v;
        }
    }
    let date = make_date(day(t), make_time(parts[0], parts[1], parts[2], parts[3]));
    Ok(finish(rt, ci, local, date))
}

fn set_hours(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, true, 0)
}
fn set_minutes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, true, 1)
}
fn set_seconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, true, 2)
}
fn set_milliseconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, true, 3)
}
fn set_utc_hours(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, false, 0)
}
fn set_utc_minutes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, false, 1)
}
fn set_utc_seconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, false, 2)
}
fn set_utc_milliseconds(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_time_parts(rt, ci, false, 3)
}

/// `setFullYear`/`setMonth`/`setDate` and UTC forms: `first` is 0 (year), 1 (month) or 2
/// (date). With a year, a NaN time value counts as +0.
fn set_date_parts(rt: &mut Runtime, ci: &CallInfo, local: bool, first: usize) -> JsResult<Value> {
    let t = this_tv(rt, ci)?;
    let a = nums(rt, ci, 3 - first)?;
    let t = if t.is_nan() {
        if first != 0 {
            return Ok(Value::number(f64::NAN));
        }
        0.0
    } else if local {
        rt.local_time(t)
    } else {
        t
    };
    let (m, d) = month_and_date(t);
    let mut parts = [year_from_time(t), m, d];
    for (k, v) in a.iter().enumerate().take(3 - first) {
        if let Some(v) = v {
            parts[first + k] = *v;
        }
    }
    let date = make_date(make_day(parts[0], parts[1], parts[2]), time_within_day(t));
    Ok(finish(rt, ci, local, date))
}

fn set_full_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, true, 0)
}
fn set_month(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, true, 1)
}
fn set_date(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, true, 2)
}
fn set_utc_full_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, false, 0)
}
fn set_utc_month(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, false, 1)
}
fn set_utc_date(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    set_date_parts(rt, ci, false, 2)
}

fn set_time(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    this_tv(rt, ci)?;
    let v = rt.arg(ci, 0);
    let t = rt.to_number(v)?;
    Ok(set_tv(rt, ci, time_clip(t)))
}

/// Annex B `setYear`.
fn set_year(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let t = this_tv(rt, ci)?;
    let v = rt.arg(ci, 0);
    let y = rt.to_number(v)?;
    let t = if t.is_nan() { 0.0 } else { rt.local_time(t) };
    let yyyy = make_full_year(y);
    if yyyy.is_nan() {
        return Ok(set_tv(rt, ci, f64::NAN));
    }
    let (m, d) = month_and_date(t);
    let date = make_date(make_day(yyyy, m, d), time_within_day(t));
    Ok(finish(rt, ci, true, date))
}

// ----- strings -----

fn year_str(y: f64) -> String {
    if y < 0.0 {
        format!("-{:04}", -y)
    } else {
        format!("{y:04}")
    }
}

fn date_part(t: f64) -> String {
    let (m, d) = month_and_date(t);
    format!(
        "{} {} {:02} {}",
        DAYS[week_day(t) as usize],
        MONTHS[m as usize],
        d,
        year_str(year_from_time(t))
    )
}

fn time_part(t: f64) -> String {
    format!("{:02}:{:02}:{:02}", hour(t), minute(t), second(t))
}

fn tz_part(offset_ms: f64) -> String {
    let mins = (offset_ms / MS_PER_MINUTE).round();
    let sign = if mins >= 0.0 { '+' } else { '-' };
    let a = mins.abs();
    format!("GMT{sign}{:02}{:02}", (a / 60.0).floor(), a % 60.0)
}

fn date_to_string(rt: &Runtime, tv: f64) -> String {
    if tv.is_nan() {
        return "Invalid Date".into();
    }
    let t = rt.local_time(tv);
    format!(
        "{} {} {}",
        date_part(t),
        time_part(t),
        tz_part(rt.local_offset(tv))
    )
}

fn string_method(
    rt: &mut Runtime,
    ci: &CallInfo,
    f: fn(&Runtime, f64) -> String,
) -> JsResult<Value> {
    let tv = this_tv(rt, ci)?;
    let s = if tv.is_nan() {
        "Invalid Date".to_string()
    } else {
        f(rt, tv)
    };
    Ok(rt.new_str(&s))
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    string_method(rt, ci, date_to_string)
}

fn to_date_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    string_method(rt, ci, |rt, tv| date_part(rt.local_time(tv)))
}

fn to_time_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    string_method(rt, ci, |rt, tv| {
        format!(
            "{} {}",
            time_part(rt.local_time(tv)),
            tz_part(rt.local_offset(tv))
        )
    })
}

fn to_locale_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let tv = this_tv(rt, ci)?;
    intl::date_to_locale_string(rt, ci, tv, intl::Required::Any, intl::Defaults::All)
}

fn to_locale_date_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let tv = this_tv(rt, ci)?;
    intl::date_to_locale_string(rt, ci, tv, intl::Required::Date, intl::Defaults::Date)
}

fn to_locale_time_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let tv = this_tv(rt, ci)?;
    intl::date_to_locale_string(rt, ci, tv, intl::Required::Time, intl::Defaults::Time)
}

fn to_utc_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    string_method(rt, ci, |_, t| {
        let (m, d) = month_and_date(t);
        format!(
            "{}, {:02} {} {} {} GMT",
            DAYS[week_day(t) as usize],
            d,
            MONTHS[m as usize],
            year_str(year_from_time(t)),
            time_part(t)
        )
    })
}

fn iso_string(t: f64) -> String {
    let y = year_from_time(t);
    let ys = if (0.0..=9999.0).contains(&y) {
        format!("{y:04}")
    } else if y < 0.0 {
        format!("-{:06}", -y)
    } else {
        format!("+{y:06}")
    };
    let (m, d) = month_and_date(t);
    format!(
        "{ys}-{:02}-{:02}T{}.{:03}Z",
        m + 1.0,
        d,
        time_part(t),
        ms(t)
    )
}

fn to_iso_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let tv = this_tv(rt, ci)?;
    if !tv.is_finite() {
        return Err(rt.range_error("Invalid time value"));
    }
    Ok(rt.new_str(&iso_string(tv)))
}

fn to_json(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = rt.to_object(ci.this)?;
    let tv = rt.to_primitive(Value::object(o), Hint::Number)?;
    if tv.as_number().is_some_and(|n| !n.is_finite()) {
        return Ok(Value::NULL);
    }
    let k = rt.key("toISOString");
    let f = rt.get(o, k)?;
    if !rt.is_callable(f) {
        return Err(rt.type_error("toISOString is not a function"));
    }
    rt.call(f, Value::object(o), &[])
}

fn to_primitive(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let Some(o) = ci.this.as_object() else {
        return Err(rt.type_error("Date.prototype[Symbol.toPrimitive] called on non-object"));
    };
    let h = rt.arg(ci, 0);
    let hint = match h.as_string().map(|s| rt.rust_string(s)).as_deref() {
        Some("string" | "default") => Hint::String,
        Some("number") => Hint::Number,
        _ => return Err(rt.type_error("Invalid hint")),
    };
    let order = if hint == Hint::String {
        [rt.names.to_string, rt.names.value_of]
    } else {
        [rt.names.value_of, rt.names.to_string]
    };
    for name in order {
        let f = rt.get(o, PropKey::Str(name))?;
        if rt.is_callable(f) {
            let r = rt.call(f, ci.this, &[])?;
            if !r.is_object() {
                return Ok(r);
            }
        }
    }
    Err(rt.type_error("Cannot convert object to primitive value"))
}

// ----- parsing -----

/// `Date.parse`: the Date Time String Format (date-only forms are UTC, date-times without
/// an offset are local), then the formats `toString` and `toUTCString` produce.
fn parse_date(rt: &Runtime, units: &[u16]) -> f64 {
    let s: String = String::from_utf16_lossy(units);
    let s = s.trim();
    if let Some((t, local)) = parse_iso(s) {
        return if local { rt.utc(t) } else { t };
    }
    match parse_legacy(s) {
        Some((t, None)) => rt.utc(t),
        Some((t, Some(off))) => t - off,
        None => f64::NAN,
    }
}

struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl Cursor<'_> {
    fn digits(&mut self, n: usize) -> Option<f64> {
        let mut v = 0.0;
        for _ in 0..n {
            let c = *self.b.get(self.i)?;
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10.0 + f64::from(c - b'0');
            self.i += 1;
        }
        Some(v)
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.b.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn done(&self) -> bool {
        self.i == self.b.len()
    }
}

/// The time value and whether it is local time.
fn parse_iso(s: &str) -> Option<(f64, bool)> {
    let mut c = Cursor {
        b: s.as_bytes(),
        i: 0,
    };
    let year = if c.eat(b'+') {
        c.digits(6)?
    } else if c.eat(b'-') {
        let y = c.digits(6)?;
        if y == 0.0 {
            return None;
        }
        -y
    } else {
        c.digits(4)?
    };
    let (mut month, mut dayn) = (1.0, 1.0);
    if c.eat(b'-') {
        month = c.digits(2)?;
        if c.eat(b'-') {
            dayn = c.digits(2)?;
        }
    }
    if !(1.0..=12.0).contains(&month) || !(1.0..=31.0).contains(&dayn) {
        return None;
    }
    let (mut h, mut mi, mut sec, mut milli) = (0.0, 0.0, 0.0, 0.0);
    let mut local = false;
    let mut offset = 0.0;
    if c.eat(b'T') {
        h = c.digits(2)?;
        if !c.eat(b':') {
            return None;
        }
        mi = c.digits(2)?;
        if c.eat(b':') {
            sec = c.digits(2)?;
            if c.eat(b'.') {
                let start = c.i;
                let mut frac = 0.0;
                let mut scale = 100.0;
                while let Some(&d) = c.b.get(c.i) {
                    if !d.is_ascii_digit() {
                        break;
                    }
                    frac += f64::from(d - b'0') * scale;
                    scale /= 10.0;
                    c.i += 1;
                }
                if c.i == start {
                    return None;
                }
                milli = frac.floor();
            }
        }
        if h > 24.0
            || mi > 59.0
            || sec > 59.0
            || (h == 24.0 && (mi > 0.0 || sec > 0.0 || milli > 0.0))
        {
            return None;
        }
        if c.eat(b'Z') {
        } else if c.done() {
            local = true;
        } else {
            let sign = if c.eat(b'+') {
                1.0
            } else if c.eat(b'-') {
                -1.0
            } else {
                return None;
            };
            let oh = c.digits(2)?;
            if !c.eat(b':') {
                return None;
            }
            let om = c.digits(2)?;
            if oh > 23.0 || om > 59.0 {
                return None;
            }
            offset = sign * (oh * MS_PER_HOUR + om * MS_PER_MINUTE);
        }
    }
    if !c.done() {
        return None;
    }
    let t = make_date(
        make_day(year, month - 1.0, dayn),
        make_time(h, mi, sec, milli),
    );
    if t.is_nan() {
        return None;
    }
    Some((t - offset, local))
}

/// `Tue Feb 01 2022 10:20:30 GMT+0100 (…)`, `Tue, 01 Feb 2022 10:20:30 GMT` and similar
/// loose forms. Returns the time and the offset when one is given.
fn parse_legacy(s: &str) -> Option<(f64, Option<f64>)> {
    let s = match s.find('(') {
        Some(i) => &s[..i],
        None => s,
    };
    let mut month: Option<f64> = None;
    let mut numbers: Vec<f64> = Vec::new();
    let mut time: Option<(f64, f64, f64)> = None;
    let mut offset: Option<f64> = None;
    let mut negative_year = false;
    for tok in s.split(|c: char| c.is_whitespace() || c == ',') {
        if tok.is_empty() {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if let Some(m) = MONTHS
            .iter()
            .position(|m| lower.starts_with(&m.to_ascii_lowercase()))
        {
            month = Some(m as f64);
            continue;
        }
        if DAYS
            .iter()
            .any(|d| lower.starts_with(&d.to_ascii_lowercase()))
        {
            continue;
        }
        if lower == "gmt" || lower == "utc" || lower == "z" {
            offset.get_or_insert(0.0);
            continue;
        }
        if let Some(rest) = lower
            .strip_prefix("gmt")
            .or_else(|| lower.strip_prefix("utc"))
            .filter(|r| r.starts_with('+') || r.starts_with('-'))
        {
            offset = Some(parse_offset(rest)?);
            continue;
        }
        if (tok.starts_with('+') || tok.starts_with('-')) && tok.len() == 5 && time.is_some() {
            offset = Some(parse_offset(tok)?);
            continue;
        }
        if tok.contains(':') {
            let mut it = tok.split(':');
            let h: f64 = it.next()?.parse().ok()?;
            let m: f64 = it.next()?.parse().ok()?;
            let sec: f64 = match it.next() {
                Some(x) => x.parse().ok()?,
                None => 0.0,
            };
            time = Some((h, m, sec));
            continue;
        }
        if let Some(n) = tok.strip_prefix('-')
            && let Ok(v) = n.parse::<f64>()
        {
            negative_year = true;
            numbers.push(v);
            continue;
        }
        if tok.contains('/') {
            // m/d/y
            let parts: Vec<&str> = tok.split('/').collect();
            if parts.len() != 3 {
                return None;
            }
            month = Some(parts[0].parse::<f64>().ok()? - 1.0);
            numbers.push(parts[1].parse().ok()?);
            numbers.push(parts[2].parse().ok()?);
            continue;
        }
        numbers.push(tok.parse().ok()?);
    }
    let month = month?;
    let (d, mut y) = match numbers.as_slice() {
        [a, b] if *a > 31.0 => (*b, *a),
        [a, b] => (*a, *b),
        _ => return None,
    };
    if negative_year {
        y = -y;
    }
    let (h, mi, sec) = time.unwrap_or((0.0, 0.0, 0.0));
    let t = make_date(make_day(y, month, d), make_time(h, mi, sec, 0.0));
    if t.is_nan() {
        return None;
    }
    Some((t, offset))
}

/// `+hhmm` / `-hh:mm` → milliseconds.
fn parse_offset(s: &str) -> Option<f64> {
    let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
    let digits: String = s[1..].chars().filter(|c| *c != ':').collect();
    if digits.len() != 4 {
        return None;
    }
    let h: f64 = digits[..2].parse().ok()?;
    let m: f64 = digits[2..].parse().ok()?;
    Some(sign * (h * MS_PER_HOUR + m * MS_PER_MINUTE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        assert_eq!(year_from_time(0.0), 1970.0);
        assert_eq!(year_from_time(-1.0), 1969.0);
        let t = make_date(make_day(2024.0, 1.0, 29.0), make_time(12.0, 0.0, 0.0, 0.0));
        assert_eq!(month_and_date(t), (1.0, 29.0));
        assert_eq!(iso_string(t), "2024-02-29T12:00:00.000Z");
        assert_eq!(iso_string(-62198755200000.0), "-000001-01-01T00:00:00.000Z");
        assert_eq!(parse_iso("2024-02-29T12:00:00Z").map(|x| x.0), Some(t));
        assert_eq!(parse_iso("1970").map(|x| x.0), Some(0.0));
        assert_eq!(
            parse_legacy("Thu, 29 Feb 2024 12:00:00 GMT").map(|x| x.0),
            Some(t)
        );
        assert_eq!(
            parse_legacy("Thu Feb 29 2024 13:00:00 GMT+0100 (CET)"),
            Some((t + MS_PER_HOUR, Some(MS_PER_HOUR)))
        );
        assert_eq!(week_day(0.0), 4.0);
    }
}
