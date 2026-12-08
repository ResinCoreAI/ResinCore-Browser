//! `BigInt` (ECMA-262 §21.2) and the BigInt side of the operators (§6.1.6.2, §7.1, §13):
//! `ToNumeric`, `ToBigInt`, mixed-type checks, comparison with numbers and strings.

use std::cmp::Ordering;

use super::super::bignum::{BigInt, TooBig};
use super::super::bytecode::BinOp;
use super::super::heap::{CONFIGURABLE, ObjClass, PropKey};
use super::super::interp::CallInfo;
use super::super::ops::Hint;
use super::super::runtime::{JsResult, Runtime};
use super::super::value::{BigRef, Kind, Value};

/// The result of `ToNumeric`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Numeric {
    Num(f64),
    Big(BigRef),
}

impl Runtime {
    /// A BigInt value.
    pub(crate) fn new_bigint(&mut self, b: BigInt) -> Value {
        let r = self.heap.alloc_bigint(b);
        self.root(Value::bigint(r))
    }

    /// A BigInt result, or `RangeError` when it is too large.
    pub(crate) fn bigint_result(&mut self, r: Result<BigInt, TooBig>) -> JsResult<Value> {
        match r {
            Ok(b) => Ok(self.new_bigint(b)),
            Err(TooBig) => Err(self.range_error("Maximum BigInt size exceeded")),
        }
    }

    /// `ToNumeric`.
    pub(crate) fn to_numeric(&mut self, v: Value) -> JsResult<Numeric> {
        if let Some(n) = v.as_number() {
            return Ok(Numeric::Num(n));
        }
        let p = self.to_primitive(v, Hint::Number)?;
        if let Some(b) = p.as_bigint() {
            return Ok(Numeric::Big(b));
        }
        Ok(Numeric::Num(self.to_number(p)?))
    }

    /// `ToBigInt` (§7.1.13).
    pub(crate) fn to_bigint(&mut self, v: Value) -> JsResult<BigRef> {
        let p = self.to_primitive(v, Hint::Number)?;
        match p.kind() {
            Kind::BigInt(b) => Ok(b),
            Kind::Bool(b) => Ok(self.heap.alloc_bigint(BigInt::from_u64(b as u64))),
            Kind::String(s) => {
                let units = self.heap.str_units(s).to_vec();
                match BigInt::from_string(&units) {
                    Some(Ok(b)) => Ok(self.heap.alloc_bigint(b)),
                    Some(Err(TooBig)) => Err(self.range_error("Maximum BigInt size exceeded")),
                    None => {
                        let shown: String =
                            String::from_utf16_lossy(&units).chars().take(40).collect();
                        Err(self.throw(
                            super::super::ops::ErrorType::Syntax,
                            &format!("Cannot convert {shown} to a BigInt"),
                        ))
                    }
                }
            }
            Kind::Number(_) => Err(self.type_error("Cannot convert a Number to a BigInt")),
            Kind::Symbol(_) => Err(self.type_error("Cannot convert a Symbol to a BigInt")),
            _ => Err(self.type_error("Cannot convert undefined or null to a BigInt")),
        }
    }

    /// `ToBigInt64` / `ToBigUint64` share this: the low 64 bits.
    pub(crate) fn to_bigint_u64(&mut self, v: Value) -> JsResult<u64> {
        let b = self.to_bigint(v)?;
        Ok(self.heap.big(b).to_u64_wrapping())
    }

    /// `+` after `ToPrimitive`, when neither side is a string.
    pub(crate) fn add_numeric(&mut self, pa: Value, pb: Value) -> JsResult<Value> {
        let x = self.to_numeric(pa)?;
        let y = self.to_numeric(pb)?;
        match (x, y) {
            (Numeric::Num(x), Numeric::Num(y)) => Ok(Value::number(x + y)),
            (Numeric::Big(x), Numeric::Big(y)) => {
                let r = self.heap.big(x).add(&self.heap.big(y));
                self.bigint_result(r)
            }
            _ => Err(self.mix_error()),
        }
    }

    pub(crate) fn mix_error(&mut self) -> super::super::runtime::Abrupt {
        self.type_error("Cannot mix BigInt and other types, use explicit conversions")
    }

    /// A numeric binary operator (`-`, `*`, `/`, `%`, `**`, shifts and bitwise) on BigInts.
    pub(crate) fn bigint_binary(&mut self, op: BinOp, x: BigRef, y: BigRef) -> JsResult<Value> {
        let a = self.heap.big(x);
        let b = self.heap.big(y);
        let r = match op {
            BinOp::Add => a.add(&b),
            BinOp::Sub => a.sub(&b),
            BinOp::Mul => a.mul(&b),
            BinOp::Div | BinOp::Rem => match a.divrem(&b) {
                Some((q, r)) => Ok(if op == BinOp::Div { q } else { r }),
                None => return Err(self.range_error("Division by zero")),
            },
            BinOp::Exp => {
                if b.is_negative() {
                    return Err(self.range_error("Exponent must be non-negative"));
                }
                a.pow(&b)
            }
            BinOp::Shl => a.shl(&b),
            BinOp::Shr => a.shr(&b),
            BinOp::UShr => {
                return Err(self.type_error("BigInts have no unsigned right shift, use >> instead"));
            }
            BinOp::BitAnd => Ok(a.and(&b)),
            BinOp::BitOr => Ok(a.or(&b)),
            _ => Ok(a.xor(&b)),
        };
        self.bigint_result(r)
    }

    /// `IsLooselyEqual` for a BigInt and a number, string or BigInt.
    pub(crate) fn bigint_loose_eq(&mut self, b: BigRef, other: Value) -> bool {
        match other.kind() {
            Kind::BigInt(o) => o == b,
            Kind::Number(n) => {
                n.is_finite() && self.heap.big(b).cmp_f64(n) == Some(Ordering::Equal)
            }
            Kind::String(s) => {
                let units = self.heap.str_units(s).to_vec();
                match BigInt::from_string(&units) {
                    Some(Ok(v)) => *self.heap.big(b) == v,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// `IsLessThan` once both sides are primitives and at least one is a BigInt.
    pub(crate) fn bigint_less_than(&mut self, px: Value, py: Value) -> JsResult<Option<bool>> {
        let side = |rt: &mut Runtime, v: Value| -> JsResult<Option<Numeric>> {
            if let Some(s) = v.as_string() {
                let units = rt.heap.str_units(s).to_vec();
                return Ok(match BigInt::from_string(&units) {
                    Some(Ok(b)) => Some(Numeric::Big(rt.heap.alloc_bigint(b))),
                    _ => None,
                });
            }
            rt.to_numeric(v).map(Some)
        };
        let (Some(x), Some(y)) = (side(self, px)?, side(self, py)?) else {
            return Ok(None);
        };
        Ok(match (x, y) {
            (Numeric::Big(a), Numeric::Big(b)) => {
                Some(self.heap.big(a).cmp(&self.heap.big(b)) == Ordering::Less)
            }
            (Numeric::Big(a), Numeric::Num(n)) => {
                self.heap.big(a).cmp_f64(n).map(|o| o == Ordering::Less)
            }
            (Numeric::Num(n), Numeric::Big(b)) => {
                self.heap.big(b).cmp_f64(n).map(|o| o == Ordering::Greater)
            }
            (Numeric::Num(a), Numeric::Num(b)) => {
                if a.is_nan() || b.is_nan() {
                    None
                } else {
                    Some(a < b)
                }
            }
        })
    }

    /// `thisBigIntValue`.
    fn this_bigint(&mut self, v: Value) -> JsResult<BigRef> {
        if let Some(b) = v.as_bigint() {
            return Ok(b);
        }
        if let Some(o) = v.as_object() {
            if let Some(ObjClass::BigInt(b)) = self.heap.obj(o).map(|o| &o.class) {
                return Ok(*b);
            }
        }
        Err(self.type_error("BigInt.prototype method called on an incompatible receiver"))
    }
}

/// `NumberToBigInt`.
fn number_to_bigint(rt: &mut Runtime, n: f64) -> JsResult<Value> {
    if !n.is_finite() || n.fract() != 0.0 {
        let s = super::super::numconv::number_to_string(n);
        return Err(rt.range_error(&format!(
            "The number {s} cannot be converted to a BigInt because it is not an integer"
        )));
    }
    Ok(rt.new_bigint(BigInt::from_f64(n)))
}

fn ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if !ci.new_target.is_undefined() {
        return Err(rt.type_error("BigInt is not a constructor"));
    }
    let v = rt.arg(ci, 0);
    let prim = rt.to_primitive(v, Hint::Number)?;
    if let Some(n) = prim.as_number() {
        return number_to_bigint(rt, n);
    }
    let b = rt.to_bigint(prim)?;
    Ok(Value::bigint(b))
}

/// `ToIndex` for `asIntN`/`asUintN`.
fn bits_arg(rt: &mut Runtime, ci: &CallInfo) -> JsResult<u64> {
    let v = rt.arg(ci, 0);
    rt.to_index(v)
}

fn as_int_n(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let bits = bits_arg(rt, ci)?;
    let v = rt.arg(ci, 1);
    let b = rt.to_bigint(v)?;
    let r = rt.heap.big(b).as_int_n(bits);
    rt.bigint_result(r)
}

fn as_uint_n(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let bits = bits_arg(rt, ci)?;
    let v = rt.arg(ci, 1);
    let b = rt.to_bigint(v)?;
    let r = rt.heap.big(b).as_uint_n(bits);
    rt.bigint_result(r)
}

fn to_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let b = rt.this_bigint(ci.this)?;
    let r = rt.arg(ci, 0);
    let radix = if r.is_undefined() {
        10.0
    } else {
        rt.to_integer_or_infinity(r)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(rt.range_error("toString() radix must be between 2 and 36"));
    }
    let s = rt.heap.big(b).to_string_radix(radix as u32);
    Ok(rt.new_str(&s))
}

fn to_locale_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let b = rt.this_bigint(ci.this)?;
    let s = rt.heap.big(b).to_string_radix(10);
    Ok(rt.new_str(&s))
}

fn value_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::bigint(rt.this_bigint(ci.this)?))
}

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let proto = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.b3.bigint_proto = proto;
    let c = rt.make_ctor("BigInt", 1, ctor, proto);
    rt.define_method(c, "asIntN", 2, as_int_n);
    rt.define_method(c, "asUintN", 2, as_uint_n);
    rt.define_method(proto, "toString", 0, to_string);
    rt.define_method(proto, "toLocaleString", 0, to_locale_string);
    rt.define_method(proto, "valueOf", 0, value_of);
    let tag = rt.new_str("BigInt");
    let k = PropKey::Sym(rt.names.sym_to_string_tag);
    rt.put(proto, k, tag, CONFIGURABLE);
    rt.set_global_prop("BigInt", Value::object(c));
}
