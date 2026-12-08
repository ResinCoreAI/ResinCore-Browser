//! [`Value`]: 8 bytes, NaN-boxed in safe Rust (phase-4 design §6.1, ADR 0010).
//!
//! A number is stored as its own bits; every NaN is canonicalised to `0x7FF8_0000_0000_0000`
//! when it enters a `Value`, which frees the negative quiet-NaN space `0xFFF9…` for tags.
//! References are 32-bit arena indices, never pointers.

use std::fmt;

/// Index of an object in the heap's object arena.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct ObjRef(pub(crate) u32);

/// Index of a string in the heap's string arena.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct StrRef(pub(crate) u32);

/// Index of a symbol in the heap's symbol arena.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct SymRef(pub(crate) u32);

/// Index of a BigInt in the heap's BigInt arena (BigInts are interned: equal values share
/// one index).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BigRef(pub(crate) u32);

/// Index of an environment record.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct EnvRef(pub(crate) u32);

/// Index of compiled code.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct CodeRef(pub(crate) u32);

const TAG_SHIFT: u32 = 48;
const TAG_IMM: u64 = 0xFFF9;
const TAG_OBJ: u64 = 0xFFFA;
const TAG_STR: u64 = 0xFFFB;
const TAG_SYM: u64 = 0xFFFC;
const TAG_BIG: u64 = 0xFFFD;
const CANONICAL_NAN: u64 = 0x7FF8_0000_0000_0000;

const IMM_UNDEFINED: u64 = 0;
const IMM_NULL: u64 = 1;
const IMM_FALSE: u64 = 2;
const IMM_TRUE: u64 = 3;
const IMM_EMPTY: u64 = 4;

/// A JavaScript value.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Value(u64);

/// A decoded [`Value`], for matching.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// `undefined`
    Undefined,
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A number.
    Number(f64),
    /// A string.
    String(StrRef),
    /// A symbol.
    Symbol(SymRef),
    /// An object.
    Object(ObjRef),
    /// A BigInt.
    BigInt(BigRef),
    /// Internal marker (array hole, uninitialised binding); never visible to scripts.
    Empty,
}

impl Value {
    /// `undefined`
    pub const UNDEFINED: Value = Value((TAG_IMM << TAG_SHIFT) | IMM_UNDEFINED);
    /// `null`
    pub const NULL: Value = Value((TAG_IMM << TAG_SHIFT) | IMM_NULL);
    /// `false`
    pub const FALSE: Value = Value((TAG_IMM << TAG_SHIFT) | IMM_FALSE);
    /// `true`
    pub const TRUE: Value = Value((TAG_IMM << TAG_SHIFT) | IMM_TRUE);
    pub(crate) const EMPTY: Value = Value((TAG_IMM << TAG_SHIFT) | IMM_EMPTY);

    /// A number (NaN canonicalised).
    #[inline]
    pub fn number(n: f64) -> Value {
        if n.is_nan() {
            Value(CANONICAL_NAN)
        } else {
            Value(n.to_bits())
        }
    }

    /// A boolean.
    #[inline]
    pub fn bool(b: bool) -> Value {
        if b { Value::TRUE } else { Value::FALSE }
    }

    /// An object reference.
    #[inline]
    pub fn object(r: ObjRef) -> Value {
        Value((TAG_OBJ << TAG_SHIFT) | r.0 as u64)
    }

    /// A string reference.
    #[inline]
    pub fn string(r: StrRef) -> Value {
        Value((TAG_STR << TAG_SHIFT) | r.0 as u64)
    }

    /// A symbol reference.
    #[inline]
    pub fn symbol(r: SymRef) -> Value {
        Value((TAG_SYM << TAG_SHIFT) | r.0 as u64)
    }

    /// A BigInt reference.
    #[inline]
    pub fn bigint(r: BigRef) -> Value {
        Value((TAG_BIG << TAG_SHIFT) | r.0 as u64)
    }

    /// The BigInt, if this is one.
    #[inline]
    pub fn as_bigint(self) -> Option<BigRef> {
        if self.tag() == TAG_BIG {
            Some(BigRef((self.0 & 0xFFFF_FFFF) as u32))
        } else {
            None
        }
    }

    #[inline]
    fn tag(self) -> u64 {
        self.0 >> TAG_SHIFT
    }

    /// Decode.
    #[inline]
    pub fn kind(self) -> Kind {
        let payload = (self.0 & 0xFFFF_FFFF) as u32;
        match self.tag() {
            TAG_IMM => match self.0 & 0xFFFF_FFFF_FFFF {
                IMM_UNDEFINED => Kind::Undefined,
                IMM_NULL => Kind::Null,
                IMM_FALSE => Kind::Bool(false),
                IMM_TRUE => Kind::Bool(true),
                _ => Kind::Empty,
            },
            TAG_OBJ => Kind::Object(ObjRef(payload)),
            TAG_STR => Kind::String(StrRef(payload)),
            TAG_SYM => Kind::Symbol(SymRef(payload)),
            TAG_BIG => Kind::BigInt(BigRef(payload)),
            _ => Kind::Number(f64::from_bits(self.0)),
        }
    }

    /// Is this a number?
    #[inline]
    pub fn is_number(self) -> bool {
        self.tag() < TAG_IMM
    }

    /// The number, if this is one.
    #[inline]
    pub fn as_number(self) -> Option<f64> {
        if self.is_number() {
            Some(f64::from_bits(self.0))
        } else {
            None
        }
    }

    /// The object, if this is one.
    #[inline]
    pub fn as_object(self) -> Option<ObjRef> {
        if self.tag() == TAG_OBJ {
            Some(ObjRef((self.0 & 0xFFFF_FFFF) as u32))
        } else {
            None
        }
    }

    /// The string, if this is one.
    #[inline]
    pub fn as_string(self) -> Option<StrRef> {
        if self.tag() == TAG_STR {
            Some(StrRef((self.0 & 0xFFFF_FFFF) as u32))
        } else {
            None
        }
    }

    /// The symbol, if this is one.
    #[inline]
    pub fn as_symbol(self) -> Option<SymRef> {
        if self.tag() == TAG_SYM {
            Some(SymRef((self.0 & 0xFFFF_FFFF) as u32))
        } else {
            None
        }
    }

    /// `undefined`?
    #[inline]
    pub fn is_undefined(self) -> bool {
        self == Value::UNDEFINED
    }

    /// `null` or `undefined`?
    #[inline]
    pub fn is_nullish(self) -> bool {
        self == Value::UNDEFINED || self == Value::NULL
    }

    #[inline]
    pub(crate) fn is_empty(self) -> bool {
        self == Value::EMPTY
    }

    /// An object?
    #[inline]
    pub fn is_object(self) -> bool {
        self.tag() == TAG_OBJ
    }

    /// The boolean, if this is one.
    #[inline]
    pub fn as_bool(self) -> Option<bool> {
        if self == Value::TRUE {
            Some(true)
        } else if self == Value::FALSE {
            Some(false)
        } else {
            None
        }
    }

    /// Map `EMPTY` to `undefined`.
    #[inline]
    pub(crate) fn or_undefined(self) -> Value {
        if self.is_empty() {
            Value::UNDEFINED
        } else {
            self
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.kind())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for n in [
            0.0,
            -0.0,
            1.5,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
            f64::MAX,
        ] {
            assert_eq!(
                Value::number(n).as_number().map(f64::to_bits),
                Some(n.to_bits())
            );
        }
        let nan = Value::number(f64::from_bits(0xFFFF_FFFF_FFFF_FFFF));
        assert!(nan.as_number().is_some_and(f64::is_nan));
        assert_eq!(Value::object(ObjRef(7)).as_object(), Some(ObjRef(7)));
        assert_eq!(
            Value::string(StrRef(u32::MAX)).as_string(),
            Some(StrRef(u32::MAX))
        );
        assert_eq!(Value::UNDEFINED.kind(), Kind::Undefined);
        assert_eq!(Value::EMPTY.kind(), Kind::Empty);
        assert!(!Value::NULL.is_number());
        assert_eq!(std::mem::size_of::<Value>(), 8);
    }
}
