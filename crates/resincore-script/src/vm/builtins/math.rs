//! `Math`.

use crate::vm::heap::{CONFIGURABLE, PropKey};
use crate::vm::interp::{CallInfo, NativeFn, js_pow};
use crate::vm::runtime::{JsResult, Runtime};
use crate::vm::value::Value;

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let m = rt.alloc_obj(Some(op), crate::vm::heap::ObjClass::Ordinary);
    rt.set_global_prop("Math", Value::object(m));
    let consts: [(&str, f64); 8] = [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ];
    for (n, v) in consts {
        rt.put_str(m, n, Value::number(v), 0);
    }
    let tag = rt.names.sym_to_string_tag;
    let t = rt.new_str("Math");
    rt.put(m, PropKey::Sym(tag), t, CONFIGURABLE);
    let unary: [(&str, NativeFn); 26] = [
        ("abs", abs),
        ("acos", acos),
        ("acosh", acosh),
        ("asin", asin),
        ("asinh", asinh),
        ("atan", atan),
        ("atanh", atanh),
        ("cbrt", cbrt),
        ("ceil", ceil),
        ("clz32", clz32),
        ("cos", cos),
        ("cosh", cosh),
        ("exp", exp),
        ("expm1", expm1),
        ("floor", floor),
        ("fround", fround),
        ("log", log),
        ("log1p", log1p),
        ("log10", log10),
        ("log2", log2),
        ("round", round),
        ("sign", sign),
        ("sin", sin),
        ("sinh", sinh),
        ("sqrt", sqrt),
        ("tan", tan),
    ];
    for (n, f) in unary {
        rt.define_method(m, n, 1, f);
    }
    rt.define_method(m, "tanh", 1, tanh);
    rt.define_method(m, "trunc", 1, trunc);
    rt.define_method(m, "atan2", 2, atan2);
    rt.define_method(m, "hypot", 2, hypot);
    rt.define_method(m, "imul", 2, imul);
    rt.define_method(m, "max", 2, max);
    rt.define_method(m, "min", 2, min);
    rt.define_method(m, "pow", 2, pow);
    rt.define_method(m, "random", 0, random);
}

fn num(rt: &mut Runtime, ci: &CallInfo, i: usize) -> JsResult<f64> {
    let v = rt.arg(ci, i);
    rt.to_number(v)
}

macro_rules! unary {
    ($($name:ident => $f:expr;)*) => {
        $(fn $name(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
            let x = num(rt, ci, 0)?;
            let f: fn(f64) -> f64 = $f;
            Ok(Value::number(f(x)))
        })*
    };
}

unary! {
    abs => f64::abs;
    acos => f64::acos;
    acosh => f64::acosh;
    asin => f64::asin;
    asinh => |x| if x == 0.0 { x } else { x.asinh() };
    atan => f64::atan;
    atanh => |x| if x == 0.0 { x } else { x.atanh() };
    cbrt => f64::cbrt;
    ceil => f64::ceil;
    cos => f64::cos;
    cosh => f64::cosh;
    exp => f64::exp;
    expm1 => |x| if x == 0.0 { x } else { x.exp_m1() };
    floor => f64::floor;
    fround => |x| x as f32 as f64;
    log => f64::ln;
    log1p => |x| if x == 0.0 { x } else { x.ln_1p() };
    log10 => f64::log10;
    log2 => f64::log2;
    sign => |x| if x.is_nan() || x == 0.0 { x } else { x.signum() };
    sin => f64::sin;
    sinh => |x| if x == 0.0 { x } else { x.sinh() };
    sqrt => f64::sqrt;
    tan => f64::tan;
    tanh => |x| if x == 0.0 { x } else { x.tanh() };
    trunc => f64::trunc;
}

fn round(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let x = num(rt, ci, 0)?;
    if !x.is_finite() || x == 0.0 {
        return Ok(Value::number(x));
    }
    if x > 0.0 && x < 0.5 {
        return Ok(Value::number(0.0));
    }
    if (-0.5..0.0).contains(&x) {
        return Ok(Value::number(-0.0));
    }
    let f = x.floor();
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    Ok(Value::number(if r == 0.0 && x < 0.0 { -0.0 } else { r }))
}

fn clz32(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let n = rt.to_uint32(v)?;
    Ok(Value::number(n.leading_zeros() as f64))
}

fn atan2(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let y = num(rt, ci, 0)?;
    let x = num(rt, ci, 1)?;
    Ok(Value::number(y.atan2(x)))
}

fn hypot(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut xs = Vec::with_capacity(ci.argc);
    for i in 0..ci.argc {
        xs.push(num(rt, ci, i)?);
    }
    if xs.iter().any(|x| x.is_infinite()) {
        return Ok(Value::number(f64::INFINITY));
    }
    if xs.iter().any(|x| x.is_nan()) {
        return Ok(Value::number(f64::NAN));
    }
    let m = xs.iter().fold(0.0f64, |a, &x| a.max(x.abs()));
    if m == 0.0 {
        return Ok(Value::number(0.0));
    }
    let sum: f64 = xs.iter().map(|&x| (x / m) * (x / m)).sum();
    Ok(Value::number(sum.sqrt() * m))
}

fn imul(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let a = rt.arg(ci, 0);
    let a = rt.to_uint32(a)?;
    let b = rt.arg(ci, 1);
    let b = rt.to_uint32(b)?;
    Ok(Value::number(a.wrapping_mul(b) as i32 as f64))
}

fn max(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut r = f64::NEG_INFINITY;
    let mut nan = false;
    for i in 0..ci.argc {
        let x = num(rt, ci, i)?;
        if x.is_nan() {
            nan = true;
        } else if x > r || (x == 0.0 && r == 0.0 && r.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::number(if nan { f64::NAN } else { r }))
}

fn min(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let mut r = f64::INFINITY;
    let mut nan = false;
    for i in 0..ci.argc {
        let x = num(rt, ci, i)?;
        if x.is_nan() {
            nan = true;
        } else if x < r || (x == 0.0 && r == 0.0 && x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::number(if nan { f64::NAN } else { r }))
}

fn pow(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let b = num(rt, ci, 0)?;
    let e = num(rt, ci, 1)?;
    Ok(Value::number(js_pow(b, e)))
}

fn random(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::number(rt.next_random()))
}
