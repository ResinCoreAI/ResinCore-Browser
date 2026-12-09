//! `Number` and `Number.prototype`.

use crate::vm::heap::ObjClass;
use crate::vm::interp::CallInfo;
use crate::vm::numconv::{
    number_to_radix_string, number_to_string, parse_float, to_exponential, to_fixed, to_precision,
};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::{Kind, Value};

pub(crate) fn init(rt: &mut Runtime) {
    let np = rt.intr.number_proto;
    let c = rt.make_ctor("Number", 1, number_ctor, np);
    rt.set_global_prop("Number", Value::object(c));
    let consts: [(&str, f64); 8] = [
        ("EPSILON", f64::EPSILON),
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ];
    for (n, v) in consts {
        rt.put_str(c, n, Value::number(v), 0);
    }
    rt.define_method(c, "isFinite", 1, is_finite);
    rt.define_method(c, "isInteger", 1, is_integer);
    rt.define_method(c, "isNaN", 1, is_nan);
    rt.define_method(c, "isSafeInteger", 1, is_safe_integer);
    rt.define_method(c, "parseFloat", 1, global_parse_float);
    rt.define_method(c, "parseInt", 2, global_parse_int);
    rt.define_method(np, "toExponential", 1, to_exponential_m);
    rt.define_method(np, "toFixed", 1, to_fixed_m);
    rt.define_method(np, "toLocaleString", 0, to_locale_string_m);
    rt.define_method(np, "toPrecision", 1, to_precision_m);
    rt.define_method(np, "toString", 1, to_string_m);
    rt.define_method(np, "valueOf", 0, value_of);
}

/// The global `parseFloat`, shared with `Number.parseFloat`.
pub(crate) fn global_parse_float(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    Ok(Value::number(parse_float(&s)))
}

/// The global `parseInt`, shared with `Number.parseInt`.
pub(crate) fn global_parse_int(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let s = rt.to_units(v)?;
    let rv = rt.arg(ci, 1);
    let radix = rt.to_int32(rv)?;
    Ok(Value::number(parse_int(&s, radix)))
}

fn parse_int(s: &[u16], radix: i32) -> f64 {
    let s = crate::vm::numconv::trim_js(s);
    let (neg, mut rest) = match s.first() {
        Some(0x2D) => (true, s.get(1..).unwrap_or(&[])),
        Some(0x2B) => (false, s.get(1..).unwrap_or(&[])),
        _ => (false, s),
    };
    let mut r = radix;
    let mut strip = true;
    if r != 0 {
        if !(2..=36).contains(&r) {
            return f64::NAN;
        }
        if r != 16 {
            strip = false;
        }
    } else {
        r = 10;
    }
    if strip
        && rest.len() >= 2
        && rest.first() == Some(&0x30)
        && matches!(rest.get(1), Some(0x78) | Some(0x58))
    {
        rest = rest.get(2..).unwrap_or(&[]);
        r = 16;
    }
    let digit = |c: u16| -> Option<u32> {
        let c = char::from_u32(c as u32)?;
        c.to_digit(36).filter(|&d| d < r as u32)
    };
    let end = rest
        .iter()
        .position(|&c| digit(c).is_none())
        .unwrap_or(rest.len());
    let digits = rest.get(..end).unwrap_or(&[]);
    if digits.is_empty() {
        return f64::NAN;
    }
    let value = if r == 10 {
        // Exact decimal rounding through the float parser (bounded by the string length).
        let text: String = digits.iter().map(|&c| c as u8 as char).collect();
        text.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        let mut acc = 0.0f64;
        for &c in digits {
            acc = acc * r as f64 + digit(c).unwrap_or(0) as f64;
        }
        acc
    };
    if neg { -value } else { value }
}

fn number_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let n = if ci.argc == 0 {
        0.0
    } else {
        let v = rt.arg(ci, 0);
        match rt.to_numeric(v)? {
            super::bigint::Numeric::Num(n) => n,
            super::bigint::Numeric::Big(b) => rt.heap.big(b).to_f64(),
        }
    };
    if ci.new_target.is_undefined() {
        return Ok(Value::number(n));
    }
    let np = rt.intr.number_proto;
    let p = rt.proto_from_ctor(ci.new_target, np)?;
    Ok(Value::object(rt.alloc_obj(Some(p), ObjClass::Number(n))))
}

fn is_finite(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(v.as_number().is_some_and(f64::is_finite)))
}

fn is_integer(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(
        v.as_number()
            .is_some_and(|n| n.is_finite() && n.trunc() == n),
    ))
}

fn is_nan(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(v.as_number().is_some_and(f64::is_nan)))
}

fn is_safe_integer(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    Ok(Value::bool(v.as_number().is_some_and(|n| {
        n.is_finite() && n.trunc() == n && n.abs() <= 9_007_199_254_740_991.0
    })))
}

fn this_number(rt: &mut Runtime, v: Value) -> JsResult<f64> {
    if let Some(n) = v.as_number() {
        return Ok(n);
    }
    if let Kind::Object(o) = v.kind() {
        if let Some(ObjClass::Number(n)) = rt.heap.obj(o).map(|x| &x.class) {
            return Ok(*n);
        }
    }
    Err(rt.type_error("Number.prototype method called on incompatible receiver"))
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::number(this_number(rt, ci.this)?))
}

fn to_string_m(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = this_number(rt, ci.this)?;
    let rv = rt.arg(ci, 0);
    let radix = if rv.is_undefined() {
        10.0
    } else {
        rt.to_integer_or_infinity(rv)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(rt.range_error("toString() radix must be between 2 and 36"));
    }
    let s = if radix == 10.0 {
        number_to_string(x)
    } else {
        number_to_radix_string(x, radix as u32)
    };
    Ok(rt.new_str(&s))
}

fn to_locale_string_m(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = this_number(rt, ci.this)?;
    super::intl::number_to_locale_string(rt, ci, x)
}

fn to_fixed_m(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = this_number(rt, ci.this)?;
    let f = rt.arg_int(ci, 0, 0.0)?;
    if !(0.0..=100.0).contains(&f) {
        return Err(rt.range_error("toFixed() digits argument must be between 0 and 100"));
    }
    if !x.is_finite() || x.abs() >= 1e21 {
        let s = number_to_string(x);
        return Ok(rt.new_str(&s));
    }
    let s = to_fixed(x, f as u32);
    Ok(rt.new_str(&s))
}

fn to_exponential_m(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = this_number(rt, ci.this)?;
    let fv = rt.arg(ci, 0);
    let f = rt.to_integer_or_infinity(fv)?;
    if !x.is_finite() {
        let s = number_to_string(x);
        return Ok(rt.new_str(&s));
    }
    if !(0.0..=100.0).contains(&f) {
        return Err(rt.range_error("toExponential() argument must be between 0 and 100"));
    }
    let digits = if fv.is_undefined() {
        None
    } else {
        Some(f as u32)
    };
    let s = to_exponential(x, digits);
    Ok(rt.new_str(&s))
}

fn to_precision_m(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = this_number(rt, ci.this)?;
    let pv = rt.arg(ci, 0);
    if pv.is_undefined() {
        let s = number_to_string(x);
        return Ok(rt.new_str(&s));
    }
    let p = rt.to_integer_or_infinity(pv)?;
    if !x.is_finite() {
        let s = number_to_string(x);
        return Ok(rt.new_str(&s));
    }
    if !(1.0..=100.0).contains(&p) {
        return Err(rt.range_error("toPrecision() argument must be between 1 and 100"));
    }
    let s = to_precision(x, p as u32);
    Ok(rt.new_str(&s))
}
