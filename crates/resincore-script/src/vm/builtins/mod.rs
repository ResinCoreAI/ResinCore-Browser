//! Builtins of the first work package (phase-4 design §8, group VM1): Object, Function,
//! Array, String, Number, Boolean, Symbol, Math, JSON, the Error family, iterators and the
//! global functions. RegExp objects exist (literals create them) but matching waits for the
//! RegExp engine (WP-B2).

pub(crate) mod array;
pub(crate) mod bigint;
pub(crate) mod boolean;
pub(crate) mod collections;
pub(crate) mod date;
pub(crate) mod error;
pub(crate) mod function;
pub(crate) mod global;
pub(crate) mod intl;
pub(crate) mod iterator;
pub(crate) mod json;
pub(crate) mod math;
pub(crate) mod number;
pub(crate) mod object;
pub(crate) mod promise;
pub(crate) mod proxy;
pub(crate) mod reflect;
pub(crate) mod regexp;
pub(crate) mod string;
pub(crate) mod symbol;
pub(crate) mod typed;
pub(crate) mod tz;
pub(crate) mod weakref;

use super::heap::{PropKey, WC};
use super::interp::{CallInfo, NativeFn};
use super::runtime::{JsResult, Runtime};
use super::value::{ObjRef, Value};

impl Runtime {
    /// A builtin constructor linked with its prototype object.
    pub(crate) fn make_ctor(
        &mut self,
        name: &str,
        length: u32,
        f: NativeFn,
        proto: ObjRef,
    ) -> ObjRef {
        let c = self.native_fn(name, length, f, true);
        let pk = PropKey::Str(self.names.prototype);
        self.put(c, pk, Value::object(proto), 0);
        let ck = PropKey::Str(self.names.constructor);
        self.put(proto, ck, Value::object(c), WC);
        c
    }

    /// Define a global (writable, configurable, not enumerable).
    pub(crate) fn set_global_prop(&mut self, name: &str, v: Value) {
        let g = self.intr.global;
        self.put_str(g, name, v, WC);
    }

    /// `this` coerced to an object.
    pub(crate) fn this_obj(&mut self, ci: &CallInfo) -> JsResult<ObjRef> {
        self.to_object(ci.this)
    }

    /// Argument `i` converted with `ToIntegerOrInfinity`, or `default` when undefined.
    pub(crate) fn arg_int(&mut self, ci: &CallInfo, i: usize, default: f64) -> JsResult<f64> {
        let v = self.arg(ci, i);
        if v.is_undefined() {
            return Ok(default);
        }
        self.to_integer_or_infinity(v)
    }

    /// Relative index helper (`slice`-style): clamp `rel` (integer or ±∞) into `0..=len`.
    pub(crate) fn relative(rel: f64, len: f64) -> f64 {
        if rel < 0.0 {
            (len + rel).max(0.0)
        } else {
            rel.min(len)
        }
    }

    /// A callable argument or a TypeError.
    pub(crate) fn callable_arg(&mut self, ci: &CallInfo, i: usize) -> JsResult<Value> {
        let f = self.arg(ci, i);
        if !self.is_callable(f) {
            return Err(self.type_error("callback is not a function"));
        }
        Ok(f)
    }
}
