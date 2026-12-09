//! Abstract operations of ECMA-262 §7: type conversion, comparison, operators, errors and
//! iterator helpers.

use super::heap::{ObjClass, PropKey};
use super::numconv;
use super::runtime::{Abrupt, JsResult, Runtime};
use super::value::{Kind, ObjRef, StrRef, Value};

/// Largest string length (code units).
pub(crate) const MAX_STRING_LEN: usize = (1 << 29) - 1;

/// Which error constructor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorType {
    Type,
    Range,
    Reference,
    Syntax,
    Uri,
    Eval,
}

impl Runtime {
    // ---- errors ----

    pub(crate) fn make_error(&mut self, ty: ErrorType, msg: &str) -> Value {
        let proto = match ty {
            ErrorType::Type => self.intr.type_error_proto,
            ErrorType::Range => self.intr.range_error_proto,
            ErrorType::Reference => self.intr.reference_error_proto,
            ErrorType::Syntax => self.intr.syntax_error_proto,
            ErrorType::Uri => self.intr.uri_error_proto,
            ErrorType::Eval => self.intr.eval_error_proto,
        };
        let o = self.alloc_obj(Some(proto), ObjClass::Error);
        if !msg.is_empty() {
            let m = self.new_str(msg);
            let k = PropKey::Str(self.names.message);
            self.put(o, k, m, super::heap::WC);
        }
        Value::object(o)
    }

    pub(crate) fn throw(&mut self, ty: ErrorType, msg: &str) -> Abrupt {
        Abrupt::Throw(self.make_error(ty, msg))
    }

    pub(crate) fn type_error(&mut self, msg: &str) -> Abrupt {
        self.throw(ErrorType::Type, msg)
    }

    pub(crate) fn range_error(&mut self, msg: &str) -> Abrupt {
        self.throw(ErrorType::Range, msg)
    }

    pub(crate) fn reference_error(&mut self, msg: &str) -> Abrupt {
        self.throw(ErrorType::Reference, msg)
    }

    // ---- type tests ----

    pub(crate) fn is_callable(&self, v: Value) -> bool {
        v.as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| o.is_callable())
    }

    pub(crate) fn is_constructor(&self, v: Value) -> bool {
        let Some(mut o) = v.as_object() else {
            return false;
        };
        for _ in 0..10_000 {
            let Some(obj) = self.heap.obj(o) else {
                return false;
            };
            match &obj.class {
                ObjClass::Closure(c) => {
                    return self.heap.code(c.code).is_some_and(|code| {
                        code.kind.is_constructor() && code.flavor == super::bytecode::Flavor::Normal
                    });
                }
                ObjClass::Native(n) => return n.ctor,
                ObjClass::Bound { target, .. } => o = *target,
                ObjClass::Proxy { ctor, .. } => return *ctor,
                _ => return false,
            }
        }
        false
    }

    pub(crate) fn is_array(&self, v: Value) -> bool {
        v.as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| matches!(o.class, ObjClass::Array { .. }))
    }

    // ---- conversions ----

    pub(crate) fn to_boolean(&self, v: Value) -> bool {
        match v.kind() {
            Kind::Undefined | Kind::Null | Kind::Empty => false,
            Kind::Bool(b) => b,
            Kind::Number(n) => !(n == 0.0 || n.is_nan()),
            Kind::String(s) => self.heap.str_len(s) != 0,
            Kind::Symbol(_) | Kind::Object(_) => true,
            Kind::BigInt(b) => !self.heap.big(b).is_zero(),
        }
    }

    /// `ToPrimitive` with hint `"default"`, `"number"` or `"string"`.
    pub(crate) fn to_primitive(&mut self, v: Value, hint: Hint) -> JsResult<Value> {
        let Some(o) = v.as_object() else {
            return Ok(v);
        };
        let sym = PropKey::Sym(self.names.sym_to_primitive);
        let exotic = self.get(o, sym)?;
        if !exotic.is_nullish() {
            if !self.is_callable(exotic) {
                return Err(self.type_error("Symbol.toPrimitive is not a function"));
            }
            let h = match hint {
                Hint::Default => self.names.default,
                Hint::Number => self.names.number,
                Hint::String => self.names.string,
            };
            let r = self.call(exotic, v, &[Value::string(h)])?;
            if r.is_object() {
                return Err(self.type_error("Cannot convert object to primitive value"));
            }
            return Ok(r);
        }
        let order = if hint == Hint::String {
            [self.names.to_string, self.names.value_of]
        } else {
            [self.names.value_of, self.names.to_string]
        };
        for name in order {
            let f = self.get(o, PropKey::Str(name))?;
            if self.is_callable(f) {
                let r = self.call(f, v, &[])?;
                if !r.is_object() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    pub(crate) fn to_number(&mut self, v: Value) -> JsResult<f64> {
        match v.kind() {
            Kind::Number(n) => Ok(n),
            Kind::Undefined | Kind::Empty => Ok(f64::NAN),
            Kind::Null => Ok(0.0),
            Kind::Bool(b) => Ok(if b { 1.0 } else { 0.0 }),
            Kind::String(s) => {
                self.heap.flatten(s);
                Ok(numconv::string_to_number(&self.heap.str_units(s)))
            }
            Kind::Symbol(_) => Err(self.type_error("Cannot convert a Symbol value to a number")),
            Kind::BigInt(_) => Err(self.type_error("Cannot convert a BigInt value to a number")),
            Kind::Object(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                self.to_number(p)
            }
        }
    }

    pub(crate) fn to_integer_or_infinity(&mut self, v: Value) -> JsResult<f64> {
        let n = self.to_number(v)?;
        Ok(integer_or_infinity(n))
    }

    pub(crate) fn to_int32(&mut self, v: Value) -> JsResult<i32> {
        if let Some(n) = v.as_number() {
            return Ok(f64_to_int32(n));
        }
        let n = self.to_number(v)?;
        Ok(f64_to_int32(n))
    }

    pub(crate) fn to_uint32(&mut self, v: Value) -> JsResult<u32> {
        let n = self.to_number(v)?;
        Ok(f64_to_int32(n) as u32)
    }

    pub(crate) fn to_length(&mut self, v: Value) -> JsResult<f64> {
        let n = self.to_integer_or_infinity(v)?;
        Ok(n.clamp(0.0, 9_007_199_254_740_991.0))
    }

    /// `ToString` without flattening a rope (for concatenation, which keeps ropes).
    pub(crate) fn to_string_lazy(&mut self, v: Value) -> JsResult<StrRef> {
        match v.as_string() {
            Some(s) => Ok(s),
            None => self.to_string(v),
        }
    }

    /// `ToString`.
    /// A rope result is flattened: callers read the units next.
    pub(crate) fn to_string(&mut self, v: Value) -> JsResult<StrRef> {
        match v.kind() {
            Kind::String(s) => {
                self.heap.flatten(s);
                Ok(s)
            }
            Kind::Symbol(_) => Err(self.type_error("Cannot convert a Symbol value to a string")),
            Kind::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                self.to_string(p)
            }
            _ => Ok(self.primitive_to_str_ref(v)),
        }
    }

    pub(crate) fn primitive_to_str_ref(&mut self, v: Value) -> StrRef {
        match v.kind() {
            Kind::Undefined | Kind::Empty => self.names.undefined,
            Kind::Null => self.names.null,
            Kind::Bool(true) => self.names.true_,
            Kind::Bool(false) => self.names.false_,
            Kind::Number(n) => {
                if (0.0..1e9).contains(&n) && n.fract() == 0.0 {
                    let s = (n as u32).to_string();
                    if n < 1000.0 {
                        return self.intern(&s);
                    }
                    return self.new_ascii_string(&s);
                }
                let s = numconv::number_to_string(n);
                self.new_ascii_string(&s)
            }
            Kind::BigInt(b) => {
                let s = self.heap.big(b).to_string_radix(10);
                self.new_ascii_string(&s)
            }
            Kind::String(s) => s,
            Kind::Symbol(_) | Kind::Object(_) => self.names.empty,
        }
    }

    pub(crate) fn primitive_to_string(&mut self, v: Value) -> String {
        match v.kind() {
            Kind::Number(n) => numconv::number_to_string(n),
            _ => {
                let s = self.primitive_to_str_ref(v);
                self.rust_string(s)
            }
        }
    }

    /// `ToString` returning code units.
    pub(crate) fn to_units(&mut self, v: Value) -> JsResult<Vec<u16>> {
        let s = self.to_string(v)?;
        Ok(self.heap.view(s).to_utf16())
    }

    /// `ToObject`.
    pub(crate) fn to_object(&mut self, v: Value) -> JsResult<ObjRef> {
        match v.kind() {
            Kind::Object(o) => Ok(o),
            Kind::Undefined | Kind::Null | Kind::Empty => {
                Err(self.type_error("Cannot convert undefined or null to object"))
            }
            Kind::Bool(b) => {
                let p = self.intr.boolean_proto;
                Ok(self.alloc_obj(Some(p), ObjClass::Boolean(b)))
            }
            Kind::Number(n) => {
                let p = self.intr.number_proto;
                Ok(self.alloc_obj(Some(p), ObjClass::Number(n)))
            }
            Kind::String(s) => {
                let p = self.intr.string_proto;
                Ok(self.alloc_obj(Some(p), ObjClass::String(s)))
            }
            Kind::Symbol(s) => {
                let p = self.intr.symbol_proto;
                Ok(self.alloc_obj(Some(p), ObjClass::Symbol(s)))
            }
            Kind::BigInt(b) => {
                let p = self.intr.b3.bigint_proto;
                Ok(self.alloc_obj(Some(p), ObjClass::BigInt(b)))
            }
        }
    }

    /// `ToPropertyKey`.
    pub(crate) fn to_property_key(&mut self, v: Value) -> JsResult<PropKey> {
        match v.kind() {
            Kind::String(s) => Ok(self.str_key(s)),
            Kind::Symbol(s) => Ok(PropKey::Sym(s)),
            Kind::Number(n) => {
                if (0.0..4_294_967_295.0).contains(&n) && n.fract() == 0.0 {
                    Ok(PropKey::Index(n as u32))
                } else {
                    let s = self.primitive_to_str_ref(v);
                    Ok(self.str_key(s))
                }
            }
            Kind::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                self.to_property_key(p)
            }
            _ => {
                let s = self.primitive_to_str_ref(v);
                Ok(self.str_key(s))
            }
        }
    }

    /// Key for a string (array index or interned string).
    pub(crate) fn str_key(&mut self, s: StrRef) -> PropKey {
        self.heap.flatten(s);
        let interned = self.heap.strings.get(s.0).is_some_and(|x| x.interned);
        if let Some(i) = super::runtime::array_index_of_view(&self.heap.view(s)) {
            return PropKey::Index(i);
        }
        if !interned {
            return PropKey::Str(self.heap.intern_ref(s));
        }
        PropKey::Str(s)
    }

    /// A key as a value (`"0"` strings for indices).
    pub(crate) fn key_to_value(&mut self, k: PropKey) -> Value {
        match k {
            PropKey::Index(i) => {
                let s = i.to_string();
                let r = self.intern(&s);
                Value::string(r)
            }
            PropKey::Str(s) => Value::string(s),
            PropKey::Sym(s) => Value::symbol(s),
        }
    }

    // ---- operators ----

    /// `typeof`.
    pub(crate) fn type_of(&self, v: Value) -> StrRef {
        match v.kind() {
            Kind::Undefined | Kind::Empty => self.names.undefined,
            Kind::Null => self.names.object,
            Kind::Bool(_) => self.names.boolean,
            Kind::Number(_) => self.names.number,
            Kind::String(_) => self.names.string,
            Kind::Symbol(_) => self.names.symbol,
            Kind::BigInt(_) => self.names.bigint,
            Kind::Object(_) => {
                if self.is_callable(v) {
                    self.names.function
                } else {
                    self.names.object
                }
            }
        }
    }

    pub(crate) fn strict_equals(&self, a: Value, b: Value) -> bool {
        match (a.as_number(), b.as_number()) {
            (Some(x), Some(y)) => x == y,
            (None, None) => {
                if a == b {
                    return true;
                }
                match (a.as_string(), b.as_string()) {
                    (Some(x), Some(y)) => {
                        self.heap.str_len(x) == self.heap.str_len(y)
                            && self.heap.view(x) == self.heap.view(y)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub(crate) fn same_value_zero(&self, a: Value, b: Value) -> bool {
        match (a.as_number(), b.as_number()) {
            (Some(x), Some(y)) => x == y || (x.is_nan() && y.is_nan()),
            _ => self.strict_equals(a, b),
        }
    }

    pub(crate) fn same_value(&self, a: Value, b: Value) -> bool {
        match (a.as_number(), b.as_number()) {
            (Some(_), Some(_)) => super::object::same_value(a, b),
            _ => self.strict_equals(a, b),
        }
    }

    /// `IsLooselyEqual`.
    pub(crate) fn loose_equals(&mut self, a: Value, b: Value) -> JsResult<bool> {
        let mut a = a;
        let mut b = b;
        for _ in 0..4 {
            match (a.kind(), b.kind()) {
                (Kind::Number(x), Kind::Number(y)) => return Ok(x == y),
                (Kind::Undefined | Kind::Null, Kind::Undefined | Kind::Null) => return Ok(true),
                (Kind::Undefined | Kind::Null, _) | (_, Kind::Undefined | Kind::Null) => {
                    return Ok(false);
                }
                (Kind::BigInt(x), Kind::BigInt(_) | Kind::Number(_) | Kind::String(_)) => {
                    return Ok(self.bigint_loose_eq(x, b));
                }
                (Kind::Number(_) | Kind::String(_), Kind::BigInt(y)) => {
                    return Ok(self.bigint_loose_eq(y, a));
                }
                (Kind::Object(_), Kind::BigInt(_)) => {
                    a = self.to_primitive(a, Hint::Default)?;
                }
                (Kind::BigInt(_), Kind::Object(_)) => {
                    b = self.to_primitive(b, Hint::Default)?;
                }
                (Kind::String(_), Kind::String(_))
                | (Kind::Bool(_), Kind::Bool(_))
                | (Kind::Symbol(_), Kind::Symbol(_))
                | (Kind::Object(_), Kind::Object(_)) => return Ok(self.strict_equals(a, b)),
                (Kind::Number(_), Kind::String(_)) => {
                    b = Value::number(self.to_number(b)?);
                }
                (Kind::String(_), Kind::Number(_)) => {
                    a = Value::number(self.to_number(a)?);
                }
                (Kind::Bool(_), _) => a = Value::number(self.to_number(a)?),
                (_, Kind::Bool(_)) => b = Value::number(self.to_number(b)?),
                (Kind::Object(_), Kind::Number(_) | Kind::String(_) | Kind::Symbol(_)) => {
                    a = self.to_primitive(a, Hint::Default)?;
                }
                (Kind::Number(_) | Kind::String(_) | Kind::Symbol(_), Kind::Object(_)) => {
                    b = self.to_primitive(b, Hint::Default)?;
                }
                _ => return Ok(false),
            }
        }
        Ok(false)
    }

    /// `IsLessThan`: `None` for undefined (NaN involved).
    pub(crate) fn less_than(
        &mut self,
        a: Value,
        b: Value,
        left_first: bool,
    ) -> JsResult<Option<bool>> {
        let (px, py) = if left_first {
            let x = self.to_primitive(a, Hint::Number)?;
            let y = self.to_primitive(b, Hint::Number)?;
            (x, y)
        } else {
            let y = self.to_primitive(b, Hint::Number)?;
            let x = self.to_primitive(a, Hint::Number)?;
            (x, y)
        };
        if let (Some(x), Some(y)) = (px.as_string(), py.as_string()) {
            self.heap.flatten(x);
            self.heap.flatten(y);
            let ord = self.heap.view(x).cmp_units(&self.heap.view(y));
            return Ok(Some(ord == std::cmp::Ordering::Less));
        }
        if px.as_bigint().is_some() || py.as_bigint().is_some() {
            return self.bigint_less_than(px, py);
        }
        let nx = self.to_number(px)?;
        let ny = self.to_number(py)?;
        if nx.is_nan() || ny.is_nan() {
            return Ok(None);
        }
        Ok(Some(nx < ny))
    }

    /// String concatenation with the length limit.
    pub(crate) fn concat(&mut self, a: StrRef, b: StrRef) -> JsResult<StrRef> {
        let la = self.heap.str_len(a);
        let lb = self.heap.str_len(b);
        if la == 0 {
            return Ok(b);
        }
        if lb == 0 {
            return Ok(a);
        }
        if la + lb > MAX_STRING_LEN {
            return Err(self.range_error("Invalid string length"));
        }
        let r = self.heap.concat(a, b);
        self.scope_roots.push(Value::string(r));
        Ok(r)
    }

    /// The `+` operator.
    pub(crate) fn add(&mut self, a: Value, b: Value) -> JsResult<Value> {
        if let (Some(x), Some(y)) = (a.as_number(), b.as_number()) {
            return Ok(Value::number(x + y));
        }
        let pa = self.to_primitive(a, Hint::Default)?;
        let pb = self.to_primitive(b, Hint::Default)?;
        if pa.as_string().is_some() || pb.as_string().is_some() {
            let sa = self.to_string_lazy(pa)?;
            let sb = self.to_string_lazy(pb)?;
            return Ok(Value::string(self.concat(sa, sb)?));
        }
        self.add_numeric(pa, pb)
    }

    /// `InstanceofOperator`.
    pub(crate) fn instance_of(&mut self, v: Value, target: Value) -> JsResult<bool> {
        let Some(t) = target.as_object() else {
            return Err(self.type_error("Right-hand side of 'instanceof' is not an object"));
        };
        let key = PropKey::Sym(self.names.sym_has_instance);
        let h = self.get(t, key)?;
        if !h.is_nullish() {
            if !self.is_callable(h) {
                return Err(self.type_error("Symbol.hasInstance is not callable"));
            }
            let r = self.call(h, target, &[v])?;
            return Ok(self.to_boolean(r));
        }
        if !self.is_callable(target) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_has_instance(target, v)
    }

    /// `OrdinaryHasInstance`.
    pub(crate) fn ordinary_has_instance(&mut self, c: Value, v: Value) -> JsResult<bool> {
        if !self.is_callable(c) {
            return Ok(false);
        }
        let Some(co) = c.as_object() else {
            return Ok(false);
        };
        if let Some(ObjClass::Bound { target, .. }) = self.heap.obj(co).map(|o| &o.class) {
            let t = Value::object(*target);
            return self.instance_of(v, t);
        }
        let Some(mut o) = v.as_object() else {
            return Ok(false);
        };
        let pk = PropKey::Str(self.names.prototype);
        let proto = self.get(co, pk)?;
        let Some(proto) = proto.as_object() else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        loop {
            match self.get_prototype_of(o)? {
                None => return Ok(false),
                Some(p) if p == proto => return Ok(true),
                Some(p) => o = p,
            }
        }
    }

    /// `GetMethod`.
    pub(crate) fn get_method(&mut self, v: Value, key: PropKey) -> JsResult<Value> {
        let f = self.get_v(v, key)?;
        if f.is_nullish() {
            return Ok(Value::UNDEFINED);
        }
        if !self.is_callable(f) {
            let k = self.key_display(key);
            return Err(self.type_error(&format!("{k} is not a function")));
        }
        Ok(f)
    }

    /// `LengthOfArrayLike`.
    pub(crate) fn length_of(&mut self, o: ObjRef) -> JsResult<f64> {
        if let Some(obj) = self.heap.obj(o) {
            if let ObjClass::Array { length, .. } = obj.class {
                return Ok(length as f64);
            }
        }
        let k = self.len_key();
        let v = self.get(o, k)?;
        self.to_length(v)
    }

    /// Key for an index that may exceed the array-index range.
    pub(crate) fn index_key(&mut self, i: f64) -> PropKey {
        if (0.0..4_294_967_295.0).contains(&i) {
            PropKey::Index(i as u32)
        } else {
            let s = numconv::number_to_string(i);
            self.key(&s)
        }
    }

    /// `CreateListFromArrayLike`.
    pub(crate) fn list_from_array_like(&mut self, v: Value) -> JsResult<Vec<Value>> {
        let Some(o) = v.as_object() else {
            return Err(self.type_error("CreateListFromArrayLike called on non-object"));
        };
        let len = self.length_of(o)?;
        if len > 1_000_000.0 {
            return Err(self.range_error("Too many arguments"));
        }
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len as u32 {
            out.push(self.get(o, PropKey::Index(i))?);
        }
        Ok(out)
    }

    // ---- iterators ----

    /// `GetIterator(obj, sync)`: the iterator object and its `next` method.
    pub(crate) fn get_iterator(&mut self, v: Value) -> JsResult<(Value, Value)> {
        let key = PropKey::Sym(self.names.sym_iterator);
        let m = self.get_method(v, key)?;
        if m.is_undefined() {
            return Err(self.type_error("object is not iterable"));
        }
        let it = self.call(m, v, &[])?;
        if !it.is_object() {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let nk = PropKey::Str(self.names.next);
        let next = self.get_v(it, nk)?;
        Ok((it, next))
    }

    /// `IteratorStep` + `IteratorValue`: `None` when done.
    pub(crate) fn iterator_step(&mut self, it: Value, next: Value) -> JsResult<Option<Value>> {
        let r = self.call(next, it, &[])?;
        let Some(ro) = r.as_object() else {
            return Err(self.type_error("Iterator result is not an object"));
        };
        let dk = PropKey::Str(self.names.done);
        let done = self.get(ro, dk)?;
        if self.to_boolean(done) {
            return Ok(None);
        }
        let vk = PropKey::Str(self.names.value);
        Ok(Some(self.get(ro, vk)?))
    }

    /// `IteratorClose` for a normal completion.
    pub(crate) fn iterator_close(&mut self, it: Value) -> JsResult<()> {
        let rk = PropKey::Str(self.names.return_);
        let r = self.get_method(it, rk)?;
        if r.is_undefined() {
            return Ok(());
        }
        let res = self.call(r, it, &[])?;
        if !res.is_object() {
            return Err(self.type_error("Iterator result is not an object"));
        }
        Ok(())
    }

    /// `IteratorClose` for a throw completion: errors from `return` are ignored.
    pub(crate) fn iterator_close_quiet(&mut self, it: Value) -> JsResult<()> {
        let rk = PropKey::Str(self.names.return_);
        let r = match self.get_method(it, rk) {
            Ok(r) => r,
            Err(Abrupt::Throw(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        if r.is_undefined() {
            return Ok(());
        }
        match self.call(r, it, &[]) {
            Err(Abrupt::Terminate(t)) => Err(Abrupt::Terminate(t)),
            _ => Ok(()),
        }
    }

    /// Collect an iterable into a list (spread).
    pub(crate) fn iterate_to_list(&mut self, v: Value) -> JsResult<Vec<Value>> {
        // Fast path: a dense array whose iteration is unmodified.
        if let Some(list) = self.fast_array_values(v) {
            return Ok(list);
        }
        let (it, next) = self.get_iterator(v)?;
        let mark = self.scope_roots.len();
        self.scope_roots.push(it);
        self.scope_roots.push(next);
        let mut out = Vec::new();
        while let Some(x) = self.iterator_step(it, next)? {
            // Collected values stay rooted until the caller's scope ends.
            self.root(x);
            out.push(x);
            if out.len() % 64 == 0 {
                self.check_native_tick()?;
            }
        }
        let _ = mark;
        Ok(out)
    }

    /// The values of a dense array if iterating it is unobservable.
    pub(crate) fn fast_array_values(&mut self, v: Value) -> Option<Vec<Value>> {
        let o = v.as_object()?;
        let obj = self.heap.obj(o)?;
        let ObjClass::Array { dense, length, .. } = &obj.class else {
            return None;
        };
        if obj.proto != Some(self.intr.array_proto)
            || dense.len() != *length as usize
            || dense.iter().any(|v| v.is_empty())
            || obj
                .props
                .get(PropKey::Sym(self.names.sym_iterator))
                .is_some()
        {
            return None;
        }
        let ap = self.heap.obj(self.intr.array_proto)?;
        let iter_ok = matches!(
            ap.props.get(PropKey::Sym(self.names.sym_iterator)).map(|p| p.slot),
            Some(super::heap::Slot::Data(f)) if f == Value::object(self.intr.array_values)
        );
        let aip = self.heap.obj(self.intr.array_iter_proto)?;
        let next_ok = matches!(
            aip.props.get(PropKey::Str(self.names.next)).map(|p| p.slot),
            Some(super::heap::Slot::Data(f)) if self.is_builtin_array_iter_next(f)
        );
        if !iter_ok || !next_ok {
            return None;
        }
        let ObjClass::Array { dense, .. } = &self.heap.obj(o)?.class else {
            return None;
        };
        Some(dense.clone())
    }

    /// `CreateIterResultObject`.
    pub(crate) fn iter_result(&mut self, v: Value, done: bool) -> Value {
        let o = self.new_object();
        let vk = PropKey::Str(self.names.value);
        let dk = PropKey::Str(self.names.done);
        self.put(o, vk, v, super::heap::WEC);
        self.put(o, dk, Value::bool(done), super::heap::WEC);
        Value::object(o)
    }
}

/// Hint for `ToPrimitive`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

pub(crate) fn integer_or_infinity(n: f64) -> f64 {
    if n.is_nan() || n == 0.0 {
        0.0
    } else if n.is_infinite() {
        n
    } else {
        n.trunc()
    }
}

pub(crate) fn f64_to_int32(n: f64) -> i32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    if n.abs() < 2_147_483_648.0 {
        return n as i32;
    }
    let m = n.trunc() % 4_294_967_296.0;
    let m = if m < 0.0 { m + 4_294_967_296.0 } else { m };
    (m as u64 as u32) as i32
}

impl Runtime {
    /// `ToIndex` (§7.1.22).
    pub(crate) fn to_index(&mut self, v: Value) -> JsResult<u64> {
        if v.is_undefined() {
            return Ok(0);
        }
        let n = self.to_integer_or_infinity(v)?;
        if !(0.0..=9_007_199_254_740_991.0).contains(&n) {
            return Err(self.range_error("Invalid index"));
        }
        Ok(n as u64)
    }
}
