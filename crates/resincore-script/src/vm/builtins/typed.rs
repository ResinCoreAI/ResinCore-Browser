//! `ArrayBuffer`, the typed arrays and `DataView` (ECMA-262 §23.2, §25.1, §25.3; WP-B3).
//!
//! Buffers are fixed-length (`resizable-arraybuffer` and `arraybuffer-transfer` are later
//! than the phase's scope, and `SharedArrayBuffer`/`Atomics` are left out on purpose, design
//! §14.3). Element storage is little-endian. A typed array is an integer-indexed exotic
//! object: `object.rs` asks [`Runtime::ta_key`] whether a key is a canonical numeric string
//! of one and then reads or writes the element here instead of the property map.

use std::cmp::Ordering;

use super::super::bignum::BigInt;
use super::super::heap::{CONFIGURABLE, IterKind, ObjClass, PropKey, WC};
use super::super::interp::{CallInfo, NativeFn};
use super::super::numconv;
use super::super::runtime::{JsResult, Runtime};
use super::super::value::{Kind, ObjRef, Value};

/// Number of typed array kinds (Float16Array is out of scope).
pub(crate) const KINDS: usize = 11;

/// Largest `ArrayBuffer` in bytes, below the heap budget as well.
const MAX_BUFFER: u64 = 1 << 31;

/// The element type of a typed array.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TaKind {
    Int8,
    Uint8,
    Uint8C,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

const ALL: [TaKind; KINDS] = [
    TaKind::Int8,
    TaKind::Uint8,
    TaKind::Uint8C,
    TaKind::Int16,
    TaKind::Uint16,
    TaKind::Int32,
    TaKind::Uint32,
    TaKind::Float32,
    TaKind::Float64,
    TaKind::BigInt64,
    TaKind::BigUint64,
];

impl TaKind {
    pub(crate) fn size(self) -> usize {
        match self {
            TaKind::Int8 | TaKind::Uint8 | TaKind::Uint8C => 1,
            TaKind::Int16 | TaKind::Uint16 => 2,
            TaKind::Int32 | TaKind::Uint32 | TaKind::Float32 => 4,
            TaKind::Float64 | TaKind::BigInt64 | TaKind::BigUint64 => 8,
        }
    }

    fn name(self) -> &'static str {
        match self {
            TaKind::Int8 => "Int8Array",
            TaKind::Uint8 => "Uint8Array",
            TaKind::Uint8C => "Uint8ClampedArray",
            TaKind::Int16 => "Int16Array",
            TaKind::Uint16 => "Uint16Array",
            TaKind::Int32 => "Int32Array",
            TaKind::Uint32 => "Uint32Array",
            TaKind::Float32 => "Float32Array",
            TaKind::Float64 => "Float64Array",
            TaKind::BigInt64 => "BigInt64Array",
            TaKind::BigUint64 => "BigUint64Array",
        }
    }

    pub(crate) fn is_bigint(self) -> bool {
        matches!(self, TaKind::BigInt64 | TaKind::BigUint64)
    }

    fn index(self) -> usize {
        ALL.iter().position(|&k| k == self).unwrap_or(0)
    }
}

/// The value to store, already converted (`ToNumber` or `ToBigInt`).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Raw {
    Num(f64),
    Big(u64),
}

/// `ToInt32`-style wrap of a number to 32 bits (also used for 8 and 16 bits).
fn wrap32(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

fn clamp_u8(n: f64) -> u8 {
    if n.is_nan() || n <= 0.0 {
        return 0;
    }
    if n >= 255.0 {
        return 255;
    }
    let f = n.floor();
    let d = n - f;
    let r = if d > 0.5 || (d == 0.5 && f % 2.0 != 0.0) {
        f + 1.0
    } else {
        f
    };
    r as u8
}

/// Encode `raw` as `kind` into `out` (little-endian).
fn encode(kind: TaKind, raw: Raw, out: &mut [u8]) {
    let n = match raw {
        Raw::Num(n) => n,
        Raw::Big(b) => {
            if let Some(d) = out.get_mut(..8) {
                d.copy_from_slice(&b.to_le_bytes());
            }
            return;
        }
    };
    let bytes: [u8; 8] = match kind {
        TaKind::Int8
        | TaKind::Uint8
        | TaKind::Int16
        | TaKind::Uint16
        | TaKind::Int32
        | TaKind::Uint32 => (wrap32(n) as u64).to_le_bytes(),
        TaKind::Uint8C => (clamp_u8(n) as u64).to_le_bytes(),
        TaKind::Float32 => ((n as f32).to_bits() as u64).to_le_bytes(),
        TaKind::Float64 | TaKind::BigInt64 | TaKind::BigUint64 => n.to_bits().to_le_bytes(),
    };
    let size = kind.size().min(out.len());
    if let (Some(d), Some(s)) = (out.get_mut(..size), bytes.get(..size)) {
        d.copy_from_slice(s);
    }
}

/// The decoded element: a number, or the 64 bits of a BigInt element.
fn decode(kind: TaKind, b: &[u8]) -> Raw {
    let mut buf = [0u8; 8];
    let size = kind.size().min(b.len());
    if let (Some(d), Some(s)) = (buf.get_mut(..size), b.get(..size)) {
        d.copy_from_slice(s);
    }
    let u = u64::from_le_bytes(buf);
    match kind {
        TaKind::Int8 => Raw::Num(u as u8 as i8 as f64),
        TaKind::Uint8 | TaKind::Uint8C => Raw::Num(u as u8 as f64),
        TaKind::Int16 => Raw::Num(u as u16 as i16 as f64),
        TaKind::Uint16 => Raw::Num(u as u16 as f64),
        TaKind::Int32 => Raw::Num(u as u32 as i32 as f64),
        TaKind::Uint32 => Raw::Num(u as u32 as f64),
        TaKind::Float32 => Raw::Num(f32::from_bits(u as u32) as f64),
        TaKind::Float64 => Raw::Num(f64::from_bits(u)),
        TaKind::BigInt64 | TaKind::BigUint64 => Raw::Big(u),
    }
}

/// An `ArrayBuffer`'s storage (`None` once detached).
pub(crate) struct BufferData {
    pub(crate) data: Option<Vec<u8>>,
}

/// A typed array's internal slots.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TypedData {
    pub(crate) kind: TaKind,
    pub(crate) buffer: ObjRef,
    /// Byte offset into the buffer.
    pub(crate) offset: usize,
    /// Length in elements.
    pub(crate) length: usize,
}

/// A `DataView`'s internal slots.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewData {
    pub(crate) buffer: ObjRef,
    pub(crate) offset: usize,
    pub(crate) length: usize,
}

/// A numeric key of a typed array: a valid element index, or a canonical numeric string
/// that is not one.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TaKey {
    Valid(usize),
    Invalid,
}

/// The intrinsics of WP-B3, kept together so that the realm's intrinsic list changes in
/// one place.
#[derive(Clone, Copy)]
pub(crate) struct B3Intrinsics {
    pub(crate) bigint_proto: ObjRef,
    pub(crate) array_buffer_proto: ObjRef,
    pub(crate) array_buffer_ctor: ObjRef,
    pub(crate) data_view_proto: ObjRef,
    pub(crate) typed_array_proto: ObjRef,
    pub(crate) typed_array_ctor: ObjRef,
    pub(crate) ta_protos: [ObjRef; KINDS],
    pub(crate) ta_ctors: [ObjRef; KINDS],
    pub(crate) module_proto: ObjRef,
}

impl Default for B3Intrinsics {
    fn default() -> Self {
        let z = ObjRef(0);
        B3Intrinsics {
            bigint_proto: z,
            array_buffer_proto: z,
            array_buffer_ctor: z,
            data_view_proto: z,
            typed_array_proto: z,
            typed_array_ctor: z,
            ta_protos: [z; KINDS],
            ta_ctors: [z; KINDS],
            module_proto: z,
        }
    }
}

impl B3Intrinsics {
    pub(crate) fn all(&self) -> impl Iterator<Item = ObjRef> + '_ {
        [
            self.bigint_proto,
            self.array_buffer_proto,
            self.array_buffer_ctor,
            self.data_view_proto,
            self.typed_array_proto,
            self.typed_array_ctor,
            self.module_proto,
        ]
        .into_iter()
        .chain(self.ta_protos)
        .chain(self.ta_ctors)
    }
}

/// `CanonicalNumericIndexString` of a key that is not an array index: the number, or
/// `None` when the string is not canonical.
fn canonical_numeric(units: &[u16]) -> Option<f64> {
    let first = *units.first()?;
    if !(first == b'-' as u16
        || (b'0' as u16..=b'9' as u16).contains(&first)
        || first == b'I' as u16
        || first == b'N' as u16)
    {
        return None;
    }
    if units == [b'-' as u16, b'0' as u16] {
        return Some(-0.0);
    }
    let n = numconv::string_to_number(units);
    let back = numconv::number_to_string(n);
    if back.encode_utf16().eq(units.iter().copied()) {
        Some(n)
    } else {
        None
    }
}

impl Runtime {
    // ---- internal slots ----

    pub(crate) fn ta_data(&self, o: ObjRef) -> Option<TypedData> {
        match &self.heap.obj(o)?.class {
            ObjClass::TypedArray(t) => Some(**t),
            _ => None,
        }
    }

    fn buffer_len(&self, b: ObjRef) -> Option<usize> {
        match &self.heap.obj(b)?.class {
            ObjClass::ArrayBuffer(d) => d.data.as_ref().map(Vec::len),
            _ => None,
        }
    }

    fn is_array_buffer(&self, v: Value) -> bool {
        v.as_object()
            .and_then(|o| self.heap.obj(o))
            .is_some_and(|o| matches!(o.class, ObjClass::ArrayBuffer(_)))
    }

    pub(crate) fn is_detached(&self, b: ObjRef) -> bool {
        self.buffer_len(b).is_none()
    }

    /// The current length in elements (0 once the buffer is detached).
    pub(crate) fn ta_len(&self, t: &TypedData) -> usize {
        if self.is_detached(t.buffer) {
            0
        } else {
            t.length
        }
    }

    fn bytes(&self, b: ObjRef) -> Option<&[u8]> {
        match &self.heap.obj(b)?.class {
            ObjClass::ArrayBuffer(d) => d.data.as_deref(),
            _ => None,
        }
    }

    fn bytes_mut(&mut self, b: ObjRef) -> Option<&mut [u8]> {
        match &mut self.heap.obj_mut(b)?.class {
            ObjClass::ArrayBuffer(d) => d.data.as_deref_mut(),
            _ => None,
        }
    }

    fn raw_to_value(&mut self, kind: TaKind, raw: Raw) -> Value {
        match raw {
            Raw::Num(n) => Value::number(n),
            Raw::Big(u) => {
                let b = if kind == TaKind::BigInt64 {
                    BigInt::from_i64(u as i64)
                } else {
                    BigInt::from_u64(u)
                };
                self.new_bigint(b)
            }
        }
    }

    /// Read element `i` (undefined when out of range or detached).
    pub(crate) fn ta_get(&mut self, t: &TypedData, i: usize) -> Value {
        let size = t.kind.size();
        let raw = match self.bytes(t.buffer) {
            Some(b) if i < t.length => b.get(t.offset + i * size..).map(|s| decode(t.kind, s)),
            _ => None,
        };
        match raw {
            Some(r) => self.raw_to_value(t.kind, r),
            None => Value::UNDEFINED,
        }
    }

    /// Write converted `raw` at element `i` when it is still in range.
    fn ta_put(&mut self, t: &TypedData, i: usize, raw: Raw) {
        let size = t.kind.size();
        if i >= t.length {
            return;
        }
        if let Some(b) = self.bytes_mut(t.buffer) {
            if let Some(s) = b.get_mut(t.offset + i * size..t.offset + (i + 1) * size) {
                encode(t.kind, raw, s);
            }
        }
    }

    /// `ToNumber` or `ToBigInt` for an element of `kind`.
    pub(crate) fn ta_convert(&mut self, kind: TaKind, v: Value) -> JsResult<Raw> {
        if kind.is_bigint() {
            Ok(Raw::Big(self.to_bigint_u64(v)?))
        } else if let Some(n) = v.as_number() {
            Ok(Raw::Num(n))
        } else {
            Ok(Raw::Num(self.to_number(v)?))
        }
    }

    /// `TypedArraySetElement`: convert, then write if the index is still valid.
    pub(crate) fn ta_set_element(&mut self, o: ObjRef, key: TaKey, v: Value) -> JsResult<()> {
        let Some(t) = self.ta_data(o) else {
            return Ok(());
        };
        let raw = self.ta_convert(t.kind, v)?;
        if let TaKey::Valid(i) = key {
            if let Some(t) = self.ta_data(o) {
                if i < self.ta_len(&t) {
                    self.ta_put(&t, i, raw);
                }
            }
        }
        Ok(())
    }

    /// The numeric key of `key` on typed array `o`; `None` when `o` is not a typed array
    /// or the key is not numeric.
    pub(crate) fn ta_key(&mut self, o: ObjRef, key: PropKey) -> Option<TaKey> {
        let t = self.ta_data(o)?;
        let len = self.ta_len(&t);
        match key {
            PropKey::Index(i) => Some(if (i as usize) < len {
                TaKey::Valid(i as usize)
            } else {
                TaKey::Invalid
            }),
            PropKey::Str(s) => {
                let n = canonical_numeric(self.heap.str_units(s))?;
                // Array indices arrive as `PropKey::Index`; any other numeric string is
                // either fractional, negative, -0, too large or not finite.
                if n.fract() == 0.0
                    && n >= 0.0
                    && !(n == 0.0 && n.is_sign_negative())
                    && n < len as f64
                {
                    Some(TaKey::Valid(n as usize))
                } else {
                    Some(TaKey::Invalid)
                }
            }
            PropKey::Sym(_) => None,
        }
    }

    /// The element value of a numeric key (undefined when invalid).
    pub(crate) fn ta_key_get(&mut self, o: ObjRef, key: TaKey) -> Value {
        match (key, self.ta_data(o)) {
            (TaKey::Valid(i), Some(t)) => self.ta_get(&t, i),
            _ => Value::UNDEFINED,
        }
    }

    /// `[[DefineOwnProperty]]` for a numeric key (§10.4.5.3).
    pub(crate) fn ta_define(
        &mut self,
        o: ObjRef,
        key: TaKey,
        d: &super::super::object::Desc,
    ) -> JsResult<bool> {
        if matches!(key, TaKey::Invalid) {
            return Ok(false);
        }
        if d.configurable == Some(false)
            || d.enumerable == Some(false)
            || d.get.is_some()
            || d.set.is_some()
            || d.writable == Some(false)
        {
            return Ok(false);
        }
        if let Some(v) = d.value {
            self.ta_set_element(o, key, v)?;
        }
        Ok(true)
    }

    // ---- allocation ----

    /// `AllocateArrayBuffer(constructor, byteLength)` with the prototype already known.
    fn alloc_buffer(&mut self, proto: ObjRef, len: u64) -> JsResult<ObjRef> {
        let budget = self.limits.max_heap_bytes.saturating_sub(self.heap.bytes) as u64;
        if len > MAX_BUFFER || len > budget {
            return Err(self.range_error("Array buffer allocation failed"));
        }
        let data = vec![0u8; len as usize];
        self.heap.charge(len as usize);
        Ok(self.alloc_obj(
            Some(proto),
            ObjClass::ArrayBuffer(Box::new(BufferData { data: Some(data) })),
        ))
    }

    fn new_typed(&mut self, proto: ObjRef, t: TypedData) -> ObjRef {
        self.alloc_obj(Some(proto), ObjClass::TypedArray(Box::new(t)))
    }

    /// A fresh typed array of `kind` with `len` zeroed elements and the intrinsic
    /// prototype.
    fn create_ta(&mut self, kind: TaKind, proto: ObjRef, len: u64) -> JsResult<ObjRef> {
        let bytes = len.saturating_mul(kind.size() as u64);
        let abp = self.intr.b3.array_buffer_proto;
        let buf = self.alloc_buffer(abp, bytes)?;
        Ok(self.new_typed(
            proto,
            TypedData {
                kind,
                buffer: buf,
                offset: 0,
                length: len as usize,
            },
        ))
    }

    /// `ValidateTypedArray`: the object, its slots and current length.
    fn validate_ta(&mut self, v: Value) -> JsResult<(ObjRef, TypedData, usize)> {
        let Some((o, t)) = v.as_object().and_then(|o| Some((o, self.ta_data(o)?))) else {
            return Err(self.type_error("this is not a typed array"));
        };
        if self.is_detached(t.buffer) {
            return Err(self.type_error("Cannot perform this operation on a detached ArrayBuffer"));
        }
        let len = t.length;
        Ok((o, t, len))
    }

    /// `TypedArrayCreateFromConstructor` with one length argument or a full argument list.
    fn ta_create_from_ctor(&mut self, c: Value, args: &[Value]) -> JsResult<(ObjRef, TypedData)> {
        let v = self.construct(c, args, None)?;
        let (o, t, len) = self.validate_ta(v)?;
        if let [n] = args {
            if let Some(n) = n.as_number() {
                if (len as f64) < n {
                    return Err(self.type_error(
                        "Derived TypedArray constructor created an array which was too small",
                    ));
                }
            }
        }
        Ok((o, t))
    }

    /// `TypedArraySpeciesCreate`.
    fn ta_species_create(
        &mut self,
        exemplar: ObjRef,
        kind: TaKind,
        args: &[Value],
    ) -> JsResult<(ObjRef, TypedData)> {
        let default = Value::object(self.intr.b3.ta_ctors[kind.index()]);
        let c = self.species_constructor(exemplar, default)?;
        let (o, t) = self.ta_create_from_ctor(c, args)?;
        if t.kind.is_bigint() != kind.is_bigint() {
            return Err(self.type_error("Content type of the species result does not match"));
        }
        Ok((o, t))
    }
}

// ---------------------------------------------------------------------------------------
// ArrayBuffer
// ---------------------------------------------------------------------------------------

fn this_buffer(rt: &mut Runtime, v: Value) -> JsResult<ObjRef> {
    match v.as_object() {
        Some(o) if rt.is_array_buffer(v) => Ok(o),
        _ => Err(rt.type_error("this is not an ArrayBuffer")),
    }
}

fn array_buffer_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor ArrayBuffer requires 'new'"));
    }
    let v = rt.arg(ci, 0);
    let len = rt.to_index(v)?;
    let abp = rt.intr.b3.array_buffer_proto;
    let proto = rt.proto_from_ctor(ci.new_target, abp)?;
    Ok(Value::object(rt.alloc_buffer(proto, len)?))
}

fn is_view(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let v = rt.arg(ci, 0);
    let r = v
        .as_object()
        .and_then(|o| rt.heap.obj(o))
        .is_some_and(|o| matches!(o.class, ObjClass::TypedArray(_) | ObjClass::DataView(_)));
    Ok(Value::bool(r))
}

fn species_getter(_rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(ci.this)
}

fn buffer_byte_length(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let b = this_buffer(rt, ci.this)?;
    Ok(Value::number(rt.buffer_len(b).unwrap_or(0) as f64))
}

fn buffer_slice(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let o = this_buffer(rt, ci.this)?;
    let Some(len) = rt.buffer_len(o) else {
        return Err(rt.type_error("Cannot slice a detached ArrayBuffer"));
    };
    let len = len as f64;
    let first = Runtime::relative(rt.arg_int(ci, 0, 0.0)?, len);
    let fin = Runtime::relative(rt.arg_int(ci, 1, len)?, len);
    let new_len = (fin - first).max(0.0);
    let default = Value::object(rt.intr.b3.array_buffer_ctor);
    let c = rt.species_constructor(o, default)?;
    let n = rt.construct(c, &[Value::number(new_len)], None)?;
    let Some(no) = n.as_object().filter(|_| rt.is_array_buffer(n)) else {
        return Err(rt.type_error("ArrayBuffer subclass returned this from species constructor"));
    };
    if rt.is_detached(no) {
        return Err(rt.type_error("The new ArrayBuffer is detached"));
    }
    if no == o {
        return Err(rt.type_error("ArrayBuffer subclass returned this from species constructor"));
    }
    if (rt.buffer_len(no).unwrap_or(0) as f64) < new_len {
        return Err(rt.type_error("The new ArrayBuffer is too small"));
    }
    let Some(cur) = rt.buffer_len(o) else {
        return Err(rt.type_error("Cannot slice a detached ArrayBuffer"));
    };
    let first = first as usize;
    if first < cur {
        let count = (new_len as usize).min(cur - first);
        let src: Vec<u8> = rt
            .bytes(o)
            .and_then(|b| b.get(first..first + count))
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        if let Some(d) = rt.bytes_mut(no).and_then(|b| b.get_mut(..src.len())) {
            d.copy_from_slice(&src);
        }
    }
    Ok(n)
}

impl Runtime {
    /// `DetachArrayBuffer` (the test262 host's `$262.detachArrayBuffer`).
    pub(crate) fn detach_buffer(&mut self, v: Value) -> JsResult<()> {
        let Some(o) = v.as_object().filter(|_| self.is_array_buffer(v)) else {
            return Err(self.type_error("not an ArrayBuffer"));
        };
        if let Some(ObjClass::ArrayBuffer(d)) = self.heap.obj_mut(o).map(|x| &mut x.class) {
            d.data = None;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// %TypedArray% and the concrete constructors
// ---------------------------------------------------------------------------------------

fn typed_array_abstract(rt: &mut Runtime, _ci: &CallInfo) -> JsResult<Value> {
    Err(rt.type_error("Abstract class TypedArray not directly constructable"))
}

/// The kind a concrete constructor was made for (kept in its native `data`).
fn ctor_kind(rt: &Runtime, ci: &CallInfo) -> TaKind {
    let i = match rt.heap.obj(ci.callee).map(|o| &o.class) {
        Some(ObjClass::Native(n)) => n.data.as_number().unwrap_or(0.0) as usize,
        _ => 0,
    };
    ALL.get(i).copied().unwrap_or(TaKind::Int8)
}

fn typed_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let kind = ctor_kind(rt, ci);
    if ci.new_target.is_undefined() {
        return Err(rt.type_error(&format!("Constructor {} requires 'new'", kind.name())));
    }
    let default_proto = rt.intr.b3.ta_protos[kind.index()];
    let first = rt.arg(ci, 0);
    if ci.argc == 0 || !first.is_object() {
        let len = if ci.argc == 0 { 0 } else { rt.to_index(first)? };
        let proto = rt.proto_from_ctor(ci.new_target, default_proto)?;
        return Ok(Value::object(rt.create_ta(kind, proto, len)?));
    }
    let proto = rt.proto_from_ctor(ci.new_target, default_proto)?;
    let Some(src) = first.as_object() else {
        return Err(rt.type_error("invalid argument"));
    };
    if let Some(st) = rt.ta_data(src) {
        if rt.is_detached(st.buffer) {
            return Err(rt.type_error("Cannot construct from a detached ArrayBuffer"));
        }
        if st.kind.is_bigint() != kind.is_bigint() {
            return Err(rt.type_error("Content types of source and target differ"));
        }
        let len = st.length;
        let o = rt.create_ta(kind, proto, len as u64)?;
        let Some(t) = rt.ta_data(o) else {
            return Ok(Value::object(o));
        };
        if st.kind == kind {
            let n = len * kind.size();
            let src_bytes: Vec<u8> = rt
                .bytes(st.buffer)
                .and_then(|b| b.get(st.offset..st.offset + n))
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            if let Some(d) = rt
                .bytes_mut(t.buffer)
                .and_then(|b| b.get_mut(..src_bytes.len()))
            {
                d.copy_from_slice(&src_bytes);
            }
        } else {
            for i in 0..len {
                let raw = match rt
                    .bytes(st.buffer)
                    .and_then(|b| b.get(st.offset + i * st.kind.size()..))
                {
                    Some(s) => decode(st.kind, s),
                    None => break,
                };
                let raw = match raw {
                    Raw::Num(n) => Raw::Num(n),
                    Raw::Big(u) => {
                        // Signedness only matters through the 64 bits, which are kept.
                        Raw::Big(u)
                    }
                };
                rt.ta_put(&t, i, raw);
            }
        }
        return Ok(Value::object(o));
    }
    if rt.is_array_buffer(first) {
        let size = kind.size() as u64;
        let ov = rt.arg(ci, 1);
        let offset = rt.to_index(ov)?;
        if offset % size != 0 {
            return Err(rt.range_error(&format!(
                "start offset of {} should be a multiple of {size}",
                kind.name()
            )));
        }
        let lv = rt.arg(ci, 2);
        let new_len = if lv.is_undefined() {
            None
        } else {
            Some(rt.to_index(lv)?)
        };
        let Some(blen) = rt.buffer_len(src) else {
            return Err(rt.type_error("Cannot construct from a detached ArrayBuffer"));
        };
        let blen = blen as u64;
        let byte_len = match new_len {
            None => {
                if blen % size != 0 {
                    return Err(rt.range_error(&format!(
                        "byte length of {} should be a multiple of {size}",
                        kind.name()
                    )));
                }
                if offset > blen {
                    return Err(rt.range_error("Start offset is outside the bounds of the buffer"));
                }
                blen - offset
            }
            Some(n) => {
                let b = n.saturating_mul(size);
                if offset.saturating_add(b) > blen {
                    return Err(rt.range_error("Invalid typed array length"));
                }
                b
            }
        };
        let t = TypedData {
            kind,
            buffer: src,
            offset: offset as usize,
            length: (byte_len / size) as usize,
        };
        return Ok(Value::object(rt.new_typed(proto, t)));
    }
    // An iterable or an array-like.
    let ik = PropKey::Sym(rt.names.sym_iterator);
    let using = rt.get_method(first, ik)?;
    let values: Vec<Value> = if !using.is_undefined() {
        let it = rt.call(using, first, &[])?;
        if !it.is_object() {
            return Err(rt.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let nk = PropKey::Str(rt.names.next);
        let next = rt.get_v(it, nk)?;
        let mut out = Vec::new();
        while let Some(v) = rt.iterator_step(it, next)? {
            rt.root(v);
            out.push(v);
            rt.check_native_tick()?;
        }
        out
    } else {
        let len = rt.length_of(src)?;
        let o = rt.create_ta(kind, proto, len as u64)?;
        let mut k = 0.0;
        while k < len {
            let key = rt.index_key(k);
            let v = rt.get(src, key)?;
            rt.set(o, key, v, true)?;
            k += 1.0;
            rt.check_native_tick()?;
        }
        return Ok(Value::object(o));
    };
    let o = rt.create_ta(kind, proto, values.len() as u64)?;
    for (i, v) in values.into_iter().enumerate() {
        rt.set(o, PropKey::Index(i as u32), v, true)?;
    }
    Ok(Value::object(o))
}

fn ta_from(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let c = ci.this;
    if !rt.is_constructor(c) {
        return Err(rt.type_error("TypedArray.from: this is not a constructor"));
    }
    let source = rt.arg(ci, 0);
    let mapfn = rt.arg(ci, 1);
    let this_arg = rt.arg(ci, 2);
    let mapping = !mapfn.is_undefined();
    if mapping && !rt.is_callable(mapfn) {
        return Err(rt.type_error("TypedArray.from: mapper is not a function"));
    }
    let ik = PropKey::Sym(rt.names.sym_iterator);
    let using = rt.get_method(source, ik)?;
    let values: Vec<Value> = if !using.is_undefined() {
        let it = rt.call(using, source, &[])?;
        if !it.is_object() {
            return Err(rt.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let nk = PropKey::Str(rt.names.next);
        let next = rt.get_v(it, nk)?;
        let mut out = Vec::new();
        while let Some(v) = rt.iterator_step(it, next)? {
            rt.root(v);
            out.push(v);
            rt.check_native_tick()?;
        }
        out
    } else {
        let o = rt.to_object(source)?;
        let len = rt.length_of(o)?;
        let (target, _) = rt.ta_create_from_ctor(c, &[Value::number(len)])?;
        let mut k = 0.0;
        while k < len {
            let key = rt.index_key(k);
            let mut v = rt.get(o, key)?;
            if mapping {
                v = rt.call(mapfn, this_arg, &[v, Value::number(k)])?;
            }
            rt.set(target, key, v, true)?;
            k += 1.0;
            rt.check_native_tick()?;
        }
        return Ok(Value::object(target));
    };
    let (target, _) = rt.ta_create_from_ctor(c, &[Value::number(values.len() as f64)])?;
    for (k, v) in values.into_iter().enumerate() {
        let v = if mapping {
            rt.call(mapfn, this_arg, &[v, Value::number(k as f64)])?
        } else {
            v
        };
        rt.set(target, PropKey::Index(k as u32), v, true)?;
    }
    Ok(Value::object(target))
}

fn ta_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let c = ci.this;
    if !rt.is_constructor(c) {
        return Err(rt.type_error("TypedArray.of: this is not a constructor"));
    }
    let items = rt.args_vec(ci);
    let (target, _) = rt.ta_create_from_ctor(c, &[Value::number(items.len() as f64)])?;
    for (k, v) in items.into_iter().enumerate() {
        rt.set(target, PropKey::Index(k as u32), v, true)?;
    }
    Ok(Value::object(target))
}

// ---- %TypedArray%.prototype accessors ----

fn this_ta(rt: &mut Runtime, v: Value) -> JsResult<(ObjRef, TypedData)> {
    match v.as_object().and_then(|o| Some((o, rt.ta_data(o)?))) {
        Some(x) => Ok(x),
        None => Err(rt.type_error("this is not a typed array")),
    }
}

fn get_buffer(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (_, t) = this_ta(rt, ci.this)?;
    Ok(Value::object(t.buffer))
}

fn get_byte_length(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (_, t) = this_ta(rt, ci.this)?;
    Ok(Value::number((rt.ta_len(&t) * t.kind.size()) as f64))
}

fn get_byte_offset(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (_, t) = this_ta(rt, ci.this)?;
    let off = if rt.is_detached(t.buffer) {
        0
    } else {
        t.offset
    };
    Ok(Value::number(off as f64))
}

fn get_length(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (_, t) = this_ta(rt, ci.this)?;
    Ok(Value::number(rt.ta_len(&t) as f64))
}

fn get_to_string_tag(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    match ci.this.as_object().and_then(|o| rt.ta_data(o)) {
        Some(t) => Ok(rt.new_str(t.kind.name())),
        None => Ok(Value::UNDEFINED),
    }
}

// ---- %TypedArray%.prototype methods ----

fn ta_at(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let rel = rt.arg_int(ci, 0, 0.0)?;
    let k = if rel >= 0.0 { rel } else { len as f64 + rel };
    if k < 0.0 || k >= len as f64 {
        return Ok(Value::UNDEFINED);
    }
    let key = rt.index_key(k);
    rt.get(o, key)
}

fn copy_within(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let lenf = len as f64;
    let to = Runtime::relative(rt.arg_int(ci, 0, 0.0)?, lenf);
    let from = Runtime::relative(rt.arg_int(ci, 1, 0.0)?, lenf);
    let fin = Runtime::relative(rt.arg_int(ci, 2, lenf)?, lenf);
    let count = (fin - from).min(lenf - to);
    if count > 0.0 {
        let Some(t) = rt.ta_data(o) else {
            return Ok(Value::object(o));
        };
        if rt.is_detached(t.buffer) {
            return Err(rt.type_error("Cannot perform copyWithin on a detached ArrayBuffer"));
        }
        let size = t.kind.size();
        let cur = t.length;
        let byte_off = t.offset;
        let buffer_end = byte_off + cur * size;
        let to_b = to as usize * size + byte_off;
        let from_b = from as usize * size + byte_off;
        let mut count_b = count as usize * size;
        count_b = count_b
            .min(buffer_end.saturating_sub(from_b))
            .min(buffer_end.saturating_sub(to_b));
        if let Some(b) = rt.bytes_mut(t.buffer) {
            if from_b + count_b <= b.len() && to_b + count_b <= b.len() {
                b.copy_within(from_b..from_b + count_b, to_b);
            }
        }
    }
    Ok(Value::object(o))
}

fn ta_iter(rt: &mut Runtime, ci: &CallInfo, kind: IterKind) -> JsResult<Value> {
    let (o, _, _) = rt.validate_ta(ci.this)?;
    Ok(rt.create_array_iterator(Value::object(o), kind))
}

fn ta_entries(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    ta_iter(rt, ci, IterKind::Entries)
}

fn ta_keys(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    ta_iter(rt, ci, IterKind::Keys)
}

fn ta_values(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    ta_iter(rt, ci, IterKind::Values)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Each {
    Every,
    Some,
    ForEach,
    Find,
    FindIndex,
    FindLast,
    FindLastIndex,
}

fn each(rt: &mut Runtime, ci: &CallInfo, mode: Each) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let f = rt.callable_arg(ci, 0)?;
    let this_arg = rt.arg(ci, 1);
    let rev = matches!(mode, Each::FindLast | Each::FindLastIndex);
    for j in 0..len {
        let k = if rev { len - 1 - j } else { j };
        let key = PropKey::Index(k as u32);
        let v = rt.get(o, key)?;
        let kv = Value::number(k as f64);
        let r = rt.call(f, this_arg, &[v, kv, Value::object(o)])?;
        let b = rt.to_boolean(r);
        match mode {
            Each::Every if !b => return Ok(Value::FALSE),
            Each::Some if b => return Ok(Value::TRUE),
            Each::Find | Each::FindLast if b => return Ok(v),
            Each::FindIndex | Each::FindLastIndex if b => return Ok(kv),
            _ => {}
        }
    }
    Ok(match mode {
        Each::Every => Value::TRUE,
        Each::Some => Value::FALSE,
        Each::FindIndex | Each::FindLastIndex => Value::number(-1.0),
        _ => Value::UNDEFINED,
    })
}

fn ta_every(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::Every)
}
fn ta_some(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::Some)
}
fn ta_for_each(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::ForEach)
}
fn ta_find(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::Find)
}
fn ta_find_index(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::FindIndex)
}
fn ta_find_last(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::FindLast)
}
fn ta_find_last_index(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    each(rt, ci, Each::FindLastIndex)
}

fn ta_fill(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let v = rt.arg(ci, 0);
    let raw = rt.ta_convert(t.kind, v)?;
    let lenf = len as f64;
    let k = Runtime::relative(rt.arg_int(ci, 1, 0.0)?, lenf);
    let fin = Runtime::relative(rt.arg_int(ci, 2, lenf)?, lenf);
    let Some(t) = rt.ta_data(o) else {
        return Ok(Value::object(o));
    };
    if rt.is_detached(t.buffer) {
        return Err(rt.type_error("Cannot perform fill on a detached ArrayBuffer"));
    }
    let fin = fin.min(t.length as f64);
    let mut i = k as usize;
    while (i as f64) < fin {
        rt.ta_put(&t, i, raw);
        i += 1;
    }
    Ok(Value::object(o))
}

fn ta_filter(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let f = rt.callable_arg(ci, 0)?;
    let this_arg = rt.arg(ci, 1);
    let mut kept = Vec::new();
    for k in 0..len {
        let v = rt.get(o, PropKey::Index(k as u32))?;
        let r = rt.call(f, this_arg, &[v, Value::number(k as f64), Value::object(o)])?;
        if rt.to_boolean(r) {
            rt.root(v);
            kept.push(v);
        }
    }
    let (a, _) = rt.ta_species_create(o, t.kind, &[Value::number(kept.len() as f64)])?;
    for (n, v) in kept.into_iter().enumerate() {
        rt.set(a, PropKey::Index(n as u32), v, true)?;
    }
    Ok(Value::object(a))
}

fn ta_includes(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    if len == 0 {
        return Ok(Value::FALSE);
    }
    let lenf = len as f64;
    let n = rt.arg_int(ci, 1, 0.0)?;
    if n == f64::INFINITY {
        return Ok(Value::FALSE);
    }
    let mut k = if n >= 0.0 { n } else { (lenf + n).max(0.0) };
    let target = rt.arg(ci, 0);
    while k < lenf {
        let v = rt.get(o, PropKey::Index(k as u32))?;
        if rt.same_value_zero(v, target) {
            return Ok(Value::TRUE);
        }
        k += 1.0;
    }
    Ok(Value::FALSE)
}

fn ta_index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    if len == 0 {
        return Ok(Value::number(-1.0));
    }
    let lenf = len as f64;
    let n = rt.arg_int(ci, 1, 0.0)?;
    if n == f64::INFINITY {
        return Ok(Value::number(-1.0));
    }
    let mut k = if n >= 0.0 { n } else { (lenf + n).max(0.0) };
    let target = rt.arg(ci, 0);
    while k < lenf {
        let key = PropKey::Index(k as u32);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::number(k));
            }
        }
        k += 1.0;
    }
    Ok(Value::number(-1.0))
}

fn ta_last_index_of(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    if len == 0 {
        return Ok(Value::number(-1.0));
    }
    let lenf = len as f64;
    let n = if ci.argc > 1 {
        rt.arg_int(ci, 1, 0.0)?
    } else {
        lenf - 1.0
    };
    if n == f64::NEG_INFINITY {
        return Ok(Value::number(-1.0));
    }
    let mut k = if n >= 0.0 {
        n.min(lenf - 1.0)
    } else {
        lenf + n
    };
    let target = rt.arg(ci, 0);
    while k >= 0.0 {
        let key = PropKey::Index(k as u32);
        if rt.has_property(o, key)? {
            let v = rt.get(o, key)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::number(k));
            }
        }
        k -= 1.0;
    }
    Ok(Value::number(-1.0))
}

fn ta_join(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let sv = rt.arg(ci, 0);
    let sep: Vec<u16> = if sv.is_undefined() {
        vec![b',' as u16]
    } else {
        rt.to_units(sv)?
    };
    let mut out: Vec<u16> = Vec::new();
    for k in 0..len {
        if k > 0 {
            out.extend_from_slice(&sep);
        }
        let v = rt.get(o, PropKey::Index(k as u32))?;
        if !v.is_undefined() {
            let s = rt.to_units(v)?;
            out.extend_from_slice(&s);
        }
        if out.len() > super::super::ops::MAX_STRING_LEN {
            return Err(rt.range_error("Invalid string length"));
        }
        rt.check_native_tick()?;
    }
    Ok(Value::string(rt.new_string_units(out)))
}

fn ta_map(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let f = rt.callable_arg(ci, 0)?;
    let this_arg = rt.arg(ci, 1);
    let (a, _) = rt.ta_species_create(o, t.kind, &[Value::number(len as f64)])?;
    for k in 0..len {
        let key = PropKey::Index(k as u32);
        let v = rt.get(o, key)?;
        let m = rt.call(f, this_arg, &[v, Value::number(k as f64), Value::object(o)])?;
        rt.set(a, key, m, true)?;
    }
    Ok(Value::object(a))
}

fn reduce_impl(rt: &mut Runtime, ci: &CallInfo, right: bool) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let f = rt.callable_arg(ci, 0)?;
    let mut idx: Vec<usize> = (0..len).collect();
    if right {
        idx.reverse();
    }
    let mut it = idx.into_iter();
    let mut acc = if ci.argc >= 2 {
        rt.arg(ci, 1)
    } else {
        match it.next() {
            Some(k) => rt.get(o, PropKey::Index(k as u32))?,
            None => return Err(rt.type_error("Reduce of empty array with no initial value")),
        }
    };
    for k in it {
        let v = rt.get(o, PropKey::Index(k as u32))?;
        acc = rt.call(
            f,
            Value::UNDEFINED,
            &[acc, v, Value::number(k as f64), Value::object(o)],
        )?;
    }
    Ok(acc)
}

fn ta_reduce(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    reduce_impl(rt, ci, false)
}
fn ta_reduce_right(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    reduce_impl(rt, ci, true)
}

fn ta_reverse(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let size = t.kind.size();
    if let Some(b) = rt.bytes_mut(t.buffer) {
        if let Some(s) = b.get_mut(t.offset..t.offset + len * size) {
            let (mut lo, mut hi) = (0usize, len);
            while lo + 1 < hi {
                hi -= 1;
                for j in 0..size {
                    s.swap(lo * size + j, hi * size + j);
                }
                lo += 1;
            }
        }
    }
    Ok(Value::object(o))
}

fn ta_set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t) = this_ta(rt, ci.this)?;
    let ov = rt.arg(ci, 1);
    let offset = rt.to_integer_or_infinity(ov)?;
    if offset < 0.0 {
        return Err(rt.range_error("offset is out of bounds"));
    }
    let source = rt.arg(ci, 0);
    if let Some(st) = source.as_object().and_then(|s| rt.ta_data(s)) {
        // SetTypedArrayFromTypedArray.
        if rt.is_detached(t.buffer) {
            return Err(rt.type_error("Cannot perform set on a detached ArrayBuffer"));
        }
        let target_len = t.length;
        if rt.is_detached(st.buffer) {
            return Err(rt.type_error("Cannot perform set from a detached ArrayBuffer"));
        }
        if t.kind.is_bigint() != st.kind.is_bigint() {
            return Err(rt.type_error("Content types of source and target differ"));
        }
        let src_len = st.length;
        if offset == f64::INFINITY || src_len as f64 + offset > target_len as f64 {
            return Err(rt.range_error("offset is out of bounds"));
        }
        let off = offset as usize;
        // Copy through a temporary: source and target may share a buffer.
        let ssize = st.kind.size();
        let src_bytes: Vec<u8> = rt
            .bytes(st.buffer)
            .and_then(|b| b.get(st.offset..st.offset + src_len * ssize))
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        if st.kind == t.kind {
            let at = t.offset + off * t.kind.size();
            if let Some(d) = rt
                .bytes_mut(t.buffer)
                .and_then(|b| b.get_mut(at..at + src_bytes.len()))
            {
                d.copy_from_slice(&src_bytes);
            }
        } else {
            for i in 0..src_len {
                let raw = decode(st.kind, src_bytes.get(i * ssize..).unwrap_or(&[]));
                rt.ta_put(&t, off + i, raw);
            }
        }
        return Ok(Value::UNDEFINED);
    }
    // SetTypedArrayFromArrayLike.
    if rt.is_detached(t.buffer) {
        return Err(rt.type_error("Cannot perform set on a detached ArrayBuffer"));
    }
    let target_len = t.length;
    let src = rt.to_object(source)?;
    let src_len = rt.length_of(src)?;
    if offset == f64::INFINITY || src_len + offset > target_len as f64 {
        return Err(rt.range_error("offset is out of bounds"));
    }
    let off = offset as usize;
    let mut k = 0usize;
    while (k as f64) < src_len {
        let key = rt.index_key(k as f64);
        let v = rt.get(src, key)?;
        let raw = rt.ta_convert(t.kind, v)?;
        if let Some(t2) = rt.ta_data(o) {
            if off + k < rt.ta_len(&t2) {
                rt.ta_put(&t2, off + k, raw);
            }
        }
        k += 1;
        rt.check_native_tick()?;
    }
    Ok(Value::UNDEFINED)
}

fn ta_slice(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let lenf = len as f64;
    let k = Runtime::relative(rt.arg_int(ci, 0, 0.0)?, lenf);
    let fin = Runtime::relative(rt.arg_int(ci, 1, lenf)?, lenf);
    let count = (fin - k).max(0.0);
    let (a, at) = rt.ta_species_create(o, t.kind, &[Value::number(count)])?;
    if count > 0.0 {
        let Some(t) = rt.ta_data(o) else {
            return Ok(Value::object(a));
        };
        if rt.is_detached(t.buffer) {
            return Err(rt.type_error("Cannot perform slice on a detached ArrayBuffer"));
        }
        let fin = fin.min(t.length as f64);
        if at.kind == t.kind {
            let size = t.kind.size();
            let src_at = t.offset + k as usize * size;
            let n = ((fin - k).max(0.0) as usize * size).min(at.length * size);
            if at.buffer == t.buffer {
                // The same buffer: byte by byte in increasing order, as the spec does.
                if let Some(b) = rt.bytes_mut(t.buffer) {
                    for j in 0..n {
                        if let (Some(&x), true) = (b.get(src_at + j), at.offset + j < b.len()) {
                            b[at.offset + j] = x;
                        }
                    }
                }
            } else {
                let src: Vec<u8> = rt
                    .bytes(t.buffer)
                    .and_then(|b| b.get(src_at..src_at + n))
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default();
                if let Some(d) = rt
                    .bytes_mut(at.buffer)
                    .and_then(|b| b.get_mut(at.offset..at.offset + src.len()))
                {
                    d.copy_from_slice(&src);
                }
            }
        } else {
            let mut n = 0u32;
            let mut i = k;
            while i < fin {
                let v = rt.get(o, PropKey::Index(i as u32))?;
                rt.set(a, PropKey::Index(n), v, true)?;
                i += 1.0;
                n += 1;
            }
        }
    }
    Ok(Value::object(a))
}

/// Stable merge sort whose comparison may throw.
fn merge_sort(
    rt: &mut Runtime,
    items: &mut Vec<Value>,
    less: &mut dyn FnMut(&mut Runtime, Value, Value) -> JsResult<bool>,
) -> JsResult<()> {
    let n = items.len();
    let mut buf = items.clone();
    let mut width = 1;
    while width < n {
        let mut i = 0;
        while i < n {
            let mid = (i + width).min(n);
            let hi = (i + 2 * width).min(n);
            let (mut a, mut b, mut t) = (i, mid, i);
            while a < mid && b < hi {
                let (xa, xb) = (items[a], items[b]);
                if less(rt, xb, xa)? {
                    buf[t] = xb;
                    b += 1;
                } else {
                    buf[t] = xa;
                    a += 1;
                }
                t += 1;
                rt.check_native_tick()?;
            }
            while a < mid {
                buf[t] = items[a];
                a += 1;
                t += 1;
            }
            while b < hi {
                buf[t] = items[b];
                b += 1;
                t += 1;
            }
            i += 2 * width;
        }
        std::mem::swap(items, &mut buf);
        width *= 2;
    }
    Ok(())
}

/// The default typed array order: numbers ascending with -0 before +0 and NaN last;
/// BigInts by value.
fn default_less(rt: &Runtime, x: Value, y: Value) -> bool {
    match (x.kind(), y.kind()) {
        (Kind::Number(a), Kind::Number(b)) => {
            if a.is_nan() {
                return false;
            }
            if b.is_nan() {
                return true;
            }
            if a == 0.0 && b == 0.0 {
                return a.is_sign_negative() && !b.is_sign_negative();
            }
            a < b
        }
        (Kind::BigInt(a), Kind::BigInt(b)) => rt.heap.big(a).cmp(&rt.heap.big(b)) == Ordering::Less,
        _ => false,
    }
}

fn ta_sort(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let cmp = rt.arg(ci, 0);
    if !cmp.is_undefined() && !rt.is_callable(cmp) {
        return Err(rt.type_error("The comparison function must be either a function or undefined"));
    }
    let (o, t, len) = rt.validate_ta(ci.this)?;
    let mut items = Vec::with_capacity(len);
    for k in 0..len {
        let v = rt.ta_get(&t, k);
        items.push(v);
    }
    let mut less = |rt: &mut Runtime, x: Value, y: Value| -> JsResult<bool> {
        if cmp.is_undefined() {
            return Ok(default_less(rt, x, y));
        }
        let r = rt.call(cmp, Value::UNDEFINED, &[x, y])?;
        let n = rt.to_number(r)?;
        Ok(n < 0.0)
    };
    merge_sort(rt, &mut items, &mut less)?;
    for (k, v) in items.into_iter().enumerate() {
        let Some(t2) = rt.ta_data(o) else {
            break;
        };
        if k >= rt.ta_len(&t2) {
            break;
        }
        let raw = rt.ta_convert(t2.kind, v)?;
        rt.ta_put(&t2, k, raw);
    }
    Ok(Value::object(o))
}

fn ta_subarray(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, t) = this_ta(rt, ci.this)?;
    let src_len = rt.ta_len(&t) as f64;
    let begin = Runtime::relative(rt.arg_int(ci, 0, 0.0)?, src_len);
    let end = Runtime::relative(rt.arg_int(ci, 1, src_len)?, src_len);
    let new_len = (end - begin).max(0.0);
    let size = t.kind.size() as f64;
    let begin_off = t.offset as f64 + begin * size;
    let args = [
        Value::object(t.buffer),
        Value::number(begin_off),
        Value::number(new_len),
    ];
    let (a, _) = rt.ta_species_create(o, t.kind, &args)?;
    Ok(Value::object(a))
}

fn ta_to_locale_string(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let (o, _, len) = rt.validate_ta(ci.this)?;
    let mut out: Vec<u16> = Vec::new();
    for k in 0..len {
        if k > 0 {
            out.push(b',' as u16);
        }
        let v = rt.get(o, PropKey::Index(k as u32))?;
        if !v.is_nullish() {
            let r = rt.invoke(v, "toLocaleString", &[])?;
            let s = rt.to_units(r)?;
            out.extend_from_slice(&s);
        }
        rt.check_native_tick()?;
    }
    Ok(Value::string(rt.new_string_units(out)))
}

// ---------------------------------------------------------------------------------------
// DataView
// ---------------------------------------------------------------------------------------

fn view_data(rt: &mut Runtime, v: Value) -> JsResult<ViewData> {
    match v.as_object().and_then(|o| rt.heap.obj(o)).map(|o| &o.class) {
        Some(ObjClass::DataView(d)) => Ok(**d),
        _ => Err(rt.type_error("this is not a DataView")),
    }
}

fn data_view_ctor(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    if ci.new_target.is_undefined() {
        return Err(rt.type_error("Constructor DataView requires 'new'"));
    }
    let bv = rt.arg(ci, 0);
    let Some(buffer) = bv.as_object().filter(|_| rt.is_array_buffer(bv)) else {
        return Err(rt.type_error("First argument to DataView constructor must be an ArrayBuffer"));
    };
    let ov = rt.arg(ci, 1);
    let offset = rt.to_index(ov)?;
    let Some(blen) = rt.buffer_len(buffer) else {
        return Err(rt.type_error("Cannot construct a DataView on a detached ArrayBuffer"));
    };
    let blen = blen as u64;
    if offset > blen {
        return Err(rt.range_error("Start offset is outside the bounds of the buffer"));
    }
    let lv = rt.arg(ci, 2);
    let explicit = !lv.is_undefined();
    let view_len = if explicit {
        let l = rt.to_index(lv)?;
        if offset.saturating_add(l) > blen {
            return Err(rt.range_error("Invalid DataView length"));
        }
        l
    } else {
        blen - offset
    };
    let dvp = rt.intr.b3.data_view_proto;
    let proto = rt.proto_from_ctor(ci.new_target, dvp)?;
    let Some(blen) = rt.buffer_len(buffer) else {
        return Err(rt.type_error("Cannot construct a DataView on a detached ArrayBuffer"));
    };
    let blen = blen as u64;
    if offset > blen || (explicit && offset + view_len > blen) {
        return Err(rt.range_error("Invalid DataView length"));
    }
    let d = ViewData {
        buffer,
        offset: offset as usize,
        length: view_len as usize,
    };
    Ok(Value::object(
        rt.alloc_obj(Some(proto), ObjClass::DataView(Box::new(d))),
    ))
}

fn view_buffer(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    Ok(Value::object(view_data(rt, ci.this)?.buffer))
}

fn view_byte_length(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let d = view_data(rt, ci.this)?;
    if rt.is_detached(d.buffer) {
        return Ok(Value::number(0.0));
    }
    Ok(Value::number(d.length as f64))
}

fn view_byte_offset(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let d = view_data(rt, ci.this)?;
    if rt.is_detached(d.buffer) {
        return Ok(Value::number(0.0));
    }
    Ok(Value::number(d.offset as f64))
}

/// The element kind of a `DataView` accessor (kept in its native `data`).
fn view_kind(rt: &Runtime, ci: &CallInfo) -> TaKind {
    ctor_kind(rt, ci)
}

fn view_get(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let kind = view_kind(rt, ci);
    let d = view_data(rt, ci.this)?;
    let iv = rt.arg(ci, 0);
    let index = rt.to_index(iv)?;
    let le = rt.arg(ci, 1);
    let le = rt.to_boolean(le);
    if rt.is_detached(d.buffer) {
        return Err(rt.type_error("Cannot read from a detached ArrayBuffer"));
    }
    let size = kind.size() as u64;
    if index.saturating_add(size) > d.length as u64 {
        return Err(rt.range_error("Offset is outside the bounds of the DataView"));
    }
    let at = d.offset + index as usize;
    let mut b: Vec<u8> = rt
        .bytes(d.buffer)
        .and_then(|x| x.get(at..at + size as usize))
        .map(<[u8]>::to_vec)
        .unwrap_or_default();
    if !le {
        b.reverse();
    }
    let raw = decode(kind, &b);
    Ok(rt.raw_to_value(kind, raw))
}

fn view_set(rt: &mut Runtime, ci: &CallInfo) -> JsResult<Value> {
    let kind = view_kind(rt, ci);
    let d = view_data(rt, ci.this)?;
    let iv = rt.arg(ci, 0);
    let index = rt.to_index(iv)?;
    let v = rt.arg(ci, 1);
    let raw = rt.ta_convert(kind, v)?;
    let le = rt.arg(ci, 2);
    let le = rt.to_boolean(le);
    if rt.is_detached(d.buffer) {
        return Err(rt.type_error("Cannot write to a detached ArrayBuffer"));
    }
    let size = kind.size();
    if index.saturating_add(size as u64) > d.length as u64 {
        return Err(rt.range_error("Offset is outside the bounds of the DataView"));
    }
    let mut b = [0u8; 8];
    encode(kind, raw, &mut b);
    let b = &mut b[..size];
    if !le {
        b.reverse();
    }
    let at = d.offset + index as usize;
    if let Some(dst) = rt
        .bytes_mut(d.buffer)
        .and_then(|x| x.get_mut(at..at + size))
    {
        dst.copy_from_slice(b);
    }
    Ok(Value::UNDEFINED)
}

// ---------------------------------------------------------------------------------------
// Realm setup
// ---------------------------------------------------------------------------------------

fn getter(rt: &mut Runtime, target: ObjRef, name: &str, f: NativeFn) {
    let k = rt.key(name);
    rt.define_getter(target, k, name, f);
}

fn species(rt: &mut Runtime, c: ObjRef) {
    let k = PropKey::Sym(rt.names.sym_species);
    rt.define_getter(c, k, "[Symbol.species]", species_getter);
}

fn tag(rt: &mut Runtime, proto: ObjRef, name: &str) {
    let v = rt.new_str(name);
    let k = PropKey::Sym(rt.names.sym_to_string_tag);
    rt.put(proto, k, v, CONFIGURABLE);
}

/// A method whose native `data` carries a kind index.
fn method_with_kind(
    rt: &mut Runtime,
    target: ObjRef,
    name: &str,
    length: u32,
    f: NativeFn,
    kind: TaKind,
) {
    let func = rt.native_fn(name, length, f, false);
    if let Some(ObjClass::Native(n)) = rt.heap.obj_mut(func).map(|o| &mut o.class) {
        n.data = Value::number(kind.index() as f64);
    }
    let key = rt.key(name);
    rt.put(target, key, Value::object(func), WC);
}

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.intr.object_proto;
    let fp = rt.intr.function_proto;

    // ArrayBuffer.
    let abp = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.b3.array_buffer_proto = abp;
    let ab = rt.make_ctor("ArrayBuffer", 1, array_buffer_ctor, abp);
    rt.intr.b3.array_buffer_ctor = ab;
    rt.define_method(ab, "isView", 1, is_view);
    species(rt, ab);
    getter(rt, abp, "byteLength", buffer_byte_length);
    rt.define_method(abp, "slice", 2, buffer_slice);
    tag(rt, abp, "ArrayBuffer");
    rt.set_global_prop("ArrayBuffer", Value::object(ab));

    // %TypedArray%.
    let tap = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.b3.typed_array_proto = tap;
    let ta = rt.make_ctor("TypedArray", 0, typed_array_abstract, tap);
    rt.intr.b3.typed_array_ctor = ta;
    rt.define_method(ta, "from", 1, ta_from);
    rt.define_method(ta, "of", 0, ta_of);
    species(rt, ta);
    getter(rt, tap, "buffer", get_buffer);
    getter(rt, tap, "byteLength", get_byte_length);
    getter(rt, tap, "byteOffset", get_byte_offset);
    getter(rt, tap, "length", get_length);
    let tk = PropKey::Sym(rt.names.sym_to_string_tag);
    rt.define_getter(tap, tk, "[Symbol.toStringTag]", get_to_string_tag);
    let methods: [(&str, u32, NativeFn); 26] = [
        ("at", 1, ta_at),
        ("copyWithin", 2, copy_within),
        ("entries", 0, ta_entries),
        ("every", 1, ta_every),
        ("fill", 1, ta_fill),
        ("filter", 1, ta_filter),
        ("find", 1, ta_find),
        ("findIndex", 1, ta_find_index),
        ("findLast", 1, ta_find_last),
        ("findLastIndex", 1, ta_find_last_index),
        ("forEach", 1, ta_for_each),
        ("includes", 1, ta_includes),
        ("indexOf", 1, ta_index_of),
        ("join", 1, ta_join),
        ("keys", 0, ta_keys),
        ("lastIndexOf", 1, ta_last_index_of),
        ("map", 1, ta_map),
        ("reduce", 1, ta_reduce),
        ("reduceRight", 1, ta_reduce_right),
        ("reverse", 0, ta_reverse),
        ("set", 1, ta_set),
        ("slice", 2, ta_slice),
        ("some", 1, ta_some),
        ("sort", 1, ta_sort),
        ("subarray", 2, ta_subarray),
        ("toLocaleString", 0, ta_to_locale_string),
    ];
    for (name, len, f) in methods {
        rt.define_method(tap, name, len, f);
    }
    let values = rt.native_fn("values", 0, ta_values, false);
    rt.put_str(tap, "values", Value::object(values), WC);
    let ik = PropKey::Sym(rt.names.sym_iterator);
    rt.put(tap, ik, Value::object(values), WC);
    // `toString` is the same function object as `Array.prototype.toString`.
    let ap = rt.intr.array_proto;
    let tsk = PropKey::Str(rt.names.to_string);
    if let Some(ts) = rt.get_raw_data(ap, tsk) {
        rt.put(tap, tsk, ts, WC);
    }

    // The concrete constructors.
    for kind in ALL {
        let proto = rt.alloc_obj(Some(tap), ObjClass::Ordinary);
        let c = rt.make_ctor(kind.name(), 3, typed_ctor, proto);
        if let Some(obj) = rt.heap.obj_mut(c) {
            obj.proto = Some(ta);
            if let ObjClass::Native(n) = &mut obj.class {
                n.data = Value::number(kind.index() as f64);
            }
        }
        let bpe = Value::number(kind.size() as f64);
        rt.put_str(c, "BYTES_PER_ELEMENT", bpe, 0);
        rt.put_str(proto, "BYTES_PER_ELEMENT", bpe, 0);
        rt.intr.b3.ta_protos[kind.index()] = proto;
        rt.intr.b3.ta_ctors[kind.index()] = c;
        rt.set_global_prop(kind.name(), Value::object(c));
    }

    // DataView.
    let dvp = rt.alloc_obj(Some(op), ObjClass::Ordinary);
    rt.intr.b3.data_view_proto = dvp;
    let dv = rt.make_ctor("DataView", 1, data_view_ctor, dvp);
    getter(rt, dvp, "buffer", view_buffer);
    getter(rt, dvp, "byteLength", view_byte_length);
    getter(rt, dvp, "byteOffset", view_byte_offset);
    for kind in ALL {
        if kind == TaKind::Uint8C {
            continue;
        }
        let base = kind.name().trim_end_matches("Array");
        method_with_kind(rt, dvp, &format!("get{base}"), 1, view_get, kind);
        method_with_kind(rt, dvp, &format!("set{base}"), 2, view_set, kind);
    }
    tag(rt, dvp, "DataView");
    rt.set_global_prop("DataView", Value::object(dv));
    let _ = fp;
}
