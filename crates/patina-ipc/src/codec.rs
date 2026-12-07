//! Wire encoding (phase-3 design §12.1): little-endian, length-prefixed, every collection
//! bounded by its type, no trailing bytes, unknown enum tags rejected.
//!
//! Encoding is canonical: a value has exactly one encoding, and decoding any accepted byte
//! string then encoding the result gives back the same bytes (`bool` and `Option` tags are
//! exactly 0 or 1, lengths are exact, strings are UTF-8, enum tags are known).
//!
//! Layout of the building blocks:
//!
//! | Type | Bytes |
//! |---|---|
//! | `u8`…`u64`, `i32`, `i64` | little-endian, fixed width |
//! | `bool` | one byte, 0 or 1 |
//! | `Option<T>` | one byte 0 (none) or 1 followed by `T` |
//! | `(A, B)` | `A` then `B` |
//! | struct | its fields in declaration order ([`wire_struct!`]) |
//! | enum | a tag (`u8` for nested enums, `u16` message id for messages) then the variant's fields in order ([`wire_enum!`]) |
//! | [`BoundedString<N>`] | `u32` byte length ≤ `N`, then UTF-8 bytes |
//! | [`BoundedVec<T, N>`] | `u32` element count ≤ `N`, then the elements |

use std::fmt;

/// A value that can be written in the wire format.
pub trait Encode {
    /// Appends the encoding of `self` to `out`.
    fn encode(&self, out: &mut Vec<u8>);

    /// Appends the encodings of every element of `items`, in order. Bytes override this with
    /// one copy.
    fn encode_slice(items: &[Self], out: &mut Vec<u8>)
    where
        Self: Sized,
    {
        for x in items {
            x.encode(out);
        }
    }
}

/// A value that can be read from the wire format. Implementations never panic, never recurse
/// over input depth, and never allocate more than the remaining input allows.
pub trait Decode: Sized {
    /// Reads one value, advancing `r`.
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError>;

    /// Reads `n` values and appends them to `out`. Bytes override this with one
    /// bounds-checked copy.
    fn decode_into(r: &mut Reader<'_>, n: usize, out: &mut Vec<Self>) -> Result<(), DecodeError> {
        for _ in 0..n {
            out.push(Self::decode(r)?);
        }
        Ok(())
    }
}

/// Why decoding failed. Any of these from a renderer is a bad message (design §12.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The input ended inside a value.
    Truncated,
    /// A collection or string longer than its type allows.
    TooLong,
    /// An enum tag this build does not know.
    BadTag(u16),
    /// A string that is not UTF-8.
    BadUtf8,
    /// A `bool` byte other than 0 or 1, or another out-of-range scalar.
    BadValue,
    /// Bytes left over after the whole message.
    TrailingBytes,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("message truncated"),
            Self::TooLong => f.write_str("collection longer than its limit"),
            Self::BadTag(t) => write!(f, "unknown tag {t}"),
            Self::BadUtf8 => f.write_str("string is not UTF-8"),
            Self::BadValue => f.write_str("value out of range"),
            Self::TrailingBytes => f.write_str("trailing bytes after message"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Cursor over an input buffer.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// Starts reading `bytes` from the beginning.
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, pos: 0 }
    }

    /// Bytes not yet read.
    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    /// Takes the next `n` bytes.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let s = self
            .bytes
            .get(self.pos..end)
            .ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    /// Takes the next `N` bytes as an array.
    pub fn take_array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    /// Fails with [`DecodeError::TrailingBytes`] unless everything was read.
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }
}

/// Decodes a whole buffer as one `T`; trailing bytes are an error.
pub fn decode_exact<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut r = Reader::new(bytes);
    let v = T::decode(&mut r)?;
    r.finish()?;
    Ok(v)
}

/// Encodes `v` into a new buffer.
pub fn encode_to_vec<T: Encode + ?Sized>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    v.encode(&mut out);
    out
}

macro_rules! int_codec {
    ($($t:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
        impl Decode for $t {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Ok(<$t>::from_le_bytes(r.take_array()?))
            }
        }
    )*};
}

int_codec!(u16, u32, u64, i32, i64);

impl Encode for u8 {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }

    fn encode_slice(items: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(items);
    }
}

impl Decode for u8 {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let [b] = r.take_array()?;
        Ok(b)
    }

    fn decode_into(r: &mut Reader<'_>, n: usize, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        out.extend_from_slice(r.take(n)?);
        Ok(())
    }
}

impl Encode for bool {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
}

impl Decode for bool {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match u8::decode(r)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::BadValue),
        }
    }
}

impl<T: Encode> Encode for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(v) => {
                out.push(1);
                v.encode(out);
            }
        }
    }
}

impl<T: Decode> Decode for Option<T> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match u8::decode(r)? {
            0 => Ok(None),
            1 => Ok(Some(T::decode(r)?)),
            t => Err(DecodeError::BadTag(u16::from(t))),
        }
    }
}

impl<A: Encode, B: Encode> Encode for (A, B) {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
        self.1.encode(out);
    }
}

impl<A: Decode, B: Decode> Decode for (A, B) {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let a = A::decode(r)?;
        let b = B::decode(r)?;
        Ok((a, b))
    }
}

/// Writes a collection length. Bounded types keep their length far below `u32::MAX`.
fn encode_len(len: usize, out: &mut Vec<u8>) {
    u32::try_from(len).unwrap_or(u32::MAX).encode(out);
}

/// Reads a collection length and checks it against the type's limit `max`.
fn decode_len(r: &mut Reader<'_>, max: usize) -> Result<usize, DecodeError> {
    let len = usize::try_from(u32::decode(r)?).map_err(|_| DecodeError::TooLong)?;
    if len > max {
        return Err(DecodeError::TooLong);
    }
    Ok(len)
}

/// A UTF-8 string of at most `N` bytes.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct BoundedString<const N: usize>(String);

impl<const N: usize> BoundedString<N> {
    /// Wraps `s` if it fits in `N` bytes.
    pub fn new(s: impl Into<String>) -> Option<Self> {
        let s = s.into();
        (s.len() <= N).then_some(Self(s))
    }

    /// Wraps the longest prefix of `s` that fits in `N` bytes and ends on a char boundary.
    pub fn truncated(s: &str) -> Self {
        let mut end = s.len().min(N);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        Self(s[..end].to_owned())
    }

    /// The string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Unwraps the string.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl<const N: usize> Encode for BoundedString<N> {
    fn encode(&self, out: &mut Vec<u8>) {
        // `new` guarantees len ≤ N; N is far below u32::MAX for every use.
        encode_len(self.0.len(), out);
        out.extend_from_slice(self.0.as_bytes());
    }
}

impl<const N: usize> Decode for BoundedString<N> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = decode_len(r, N)?;
        let b = r.take(len)?;
        let s = std::str::from_utf8(b).map_err(|_| DecodeError::BadUtf8)?;
        Ok(Self(s.to_owned()))
    }
}

/// A vector of at most `N` elements.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BoundedVec<T, const N: usize>(Vec<T>);

impl<T, const N: usize> Default for BoundedVec<T, N> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T, const N: usize> BoundedVec<T, N> {
    /// Wraps `v` if it has at most `N` elements.
    pub fn new(v: Vec<T>) -> Option<Self> {
        (v.len() <= N).then_some(Self(v))
    }

    /// Appends `x`; returns it back if the vector is full.
    pub fn push(&mut self, x: T) -> Result<(), T> {
        if self.0.len() >= N {
            return Err(x);
        }
        self.0.push(x);
        Ok(())
    }

    /// The elements.
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    /// Unwraps the vector.
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<T: Encode, const N: usize> Encode for BoundedVec<T, N> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_len(self.0.len(), out);
        T::encode_slice(&self.0, out);
    }
}

impl<T: Decode, const N: usize> Decode for BoundedVec<T, N> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = decode_len(r, N)?;
        // Every element takes at least one byte, so the capacity is bounded by the input as
        // well as by `N`; an empty vector allocates nothing.
        let mut v = Vec::with_capacity(len.min(r.remaining()));
        T::decode_into(r, len, &mut v)?;
        Ok(Self(v))
    }
}

/// Implements [`Encode`] and [`Decode`] for a struct: its fields in the order listed, which
/// must be the declaration order.
macro_rules! wire_struct {
    ($name:ident { $($field:ident),+ $(,)? }) => {
        impl $crate::codec::Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                $( $crate::codec::Encode::encode(&self.$field, out); )+
            }
        }
        impl $crate::codec::Decode for $name {
            fn decode(
                r: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::DecodeError> {
                // Struct expression fields are evaluated in the order written.
                Ok($name { $( $field: $crate::codec::Decode::decode(r)?, )+ })
            }
        }
    };
}

/// Implements the wire form of an enum: a tag of type `$tag` (written with each variant)
/// followed by the variant's fields in order. Unit, tuple and struct variants are supported;
/// tuple fields are given placeholder names, struct fields their real names in declaration
/// order. Generates `wire_tag`, `encode_fields` and `decode_fields` (crate-private) and, unless
/// the invocation starts with `@fields_only`, the [`Encode`]/[`Decode`] impls.
macro_rules! wire_enum {
    (@fields_only $name:ident : $tag:ty {
        $( $id:literal => $variant:ident $( ( $($t:ident),+ ) )? $( { $($f:ident),+ } )? ),+ $(,)?
    }) => {
        impl $name {
            /// The tag that identifies this variant on the wire.
            #[allow(dead_code)]
            pub(crate) fn wire_tag(&self) -> $tag {
                match self {
                    $( wire_enum!(@wild $name $variant $( ( $($t),+ ) )? $( { $($f),+ } )?) => $id, )+
                }
            }

            /// Writes the variant's fields, without the tag.
            pub(crate) fn encode_fields(&self, out: &mut Vec<u8>) {
                let _ = &out;
                match self {
                    $( wire_enum!(@pat $name $variant $( ( $($t),+ ) )? $( { $($f),+ } )?) => {
                        $($( $crate::codec::Encode::encode($t, out); )+)?
                        $($( $crate::codec::Encode::encode($f, out); )+)?
                    } )+
                }
            }

            /// Reads the fields of the variant whose tag is `tag`.
            pub(crate) fn decode_fields(
                tag: $tag,
                r: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::DecodeError> {
                let _ = &r;
                Ok(match tag {
                    $( $id => wire_enum!(@build r $name $variant $( ( $($t),+ ) )? $( { $($f),+ } )?), )+
                    other => return Err($crate::codec::DecodeError::BadTag(u16::from(other))),
                })
            }
        }
    };
    ($name:ident : $tag:ty { $($body:tt)* }) => {
        wire_enum!(@fields_only $name : $tag { $($body)* });
        impl $crate::codec::Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                $crate::codec::Encode::encode(&self.wire_tag(), out);
                self.encode_fields(out);
            }
        }
        impl $crate::codec::Decode for $name {
            fn decode(
                r: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::DecodeError> {
                let tag = <$tag as $crate::codec::Decode>::decode(r)?;
                Self::decode_fields(tag, r)
            }
        }
    };
    (@wild $name:ident $variant:ident) => { $name::$variant };
    (@wild $name:ident $variant:ident ( $($t:ident),+ )) => { $name::$variant(..) };
    (@wild $name:ident $variant:ident { $($f:ident),+ }) => { $name::$variant { .. } };
    (@pat $name:ident $variant:ident) => { $name::$variant };
    (@pat $name:ident $variant:ident ( $($t:ident),+ )) => { $name::$variant($($t),+) };
    (@pat $name:ident $variant:ident { $($f:ident),+ }) => { $name::$variant { $($f),+ } };
    (@build $r:ident $name:ident $variant:ident) => { $name::$variant };
    (@build $r:ident $name:ident $variant:ident ( $($t:ident),+ )) => {
        $name::$variant($( wire_enum!(@one $r $t) ),+)
    };
    (@build $r:ident $name:ident $variant:ident { $($f:ident),+ }) => {
        $name::$variant { $( $f: $crate::codec::Decode::decode($r)? ),+ }
    };
    (@one $r:ident $t:ident) => { $crate::codec::Decode::decode($r)? };
}

pub(crate) use {wire_enum, wire_struct};

#[cfg(test)]
mod tests {
    use super::*;

    fn round<T: Encode + Decode + PartialEq + fmt::Debug>(v: T) {
        let mut b = Vec::new();
        v.encode(&mut b);
        assert_eq!(decode_exact::<T>(&b), Ok(v));
    }

    #[test]
    fn scalars_strings_and_vectors_round_trip() {
        round(0xABu8);
        round(-5i32);
        round(i64::MIN);
        round(u64::MAX);
        round(true);
        round(Some(7u16));
        round(None::<u16>);
        round((3u8, -1i32));
        round(BoundedString::<8>::new("ไทย").unwrap_or_default());
        round(BoundedVec::<u32, 4>::new(vec![1, 2, 3]).unwrap_or_default());
        round(BoundedVec::<u8, 4>::new(vec![9, 8, 7, 6]).unwrap_or_default());
        round(BoundedVec::<u8, 4>::default());
    }

    #[test]
    fn layout_is_little_endian_and_length_prefixed() {
        assert_eq!(encode_to_vec(&0x0102_0304u32), [4, 3, 2, 1]);
        assert_eq!(encode_to_vec(&-2i32), [0xFE, 0xFF, 0xFF, 0xFF]);
        assert_eq!(
            encode_to_vec(&BoundedString::<8>::new("ab").unwrap_or_default()),
            [2, 0, 0, 0, b'a', b'b']
        );
        assert_eq!(encode_to_vec(&Some(true)), [1, 1]);
        assert_eq!(encode_to_vec(&None::<bool>), [0]);
    }

    #[test]
    fn limits_and_garbage_are_errors() {
        assert!(BoundedString::<2>::new("abc").is_none());
        assert_eq!(BoundedString::<4>::truncated("กขค").as_str(), "ก");
        let mut b = Vec::new();
        5u32.encode(&mut b);
        b.extend_from_slice(b"abcde");
        assert_eq!(
            decode_exact::<BoundedString<4>>(&b),
            Err(DecodeError::TooLong)
        );
        assert_eq!(decode_exact::<bool>(&[2]), Err(DecodeError::BadValue));
        assert_eq!(
            decode_exact::<Option<u8>>(&[2, 0]),
            Err(DecodeError::BadTag(2))
        );
        assert_eq!(decode_exact::<u32>(&[1, 2]), Err(DecodeError::Truncated));
        assert_eq!(decode_exact::<u8>(&[1, 2]), Err(DecodeError::TrailingBytes));
        assert_eq!(
            decode_exact::<BoundedString<4>>(&[2, 0, 0, 0, 0xFF, 0xFE]),
            Err(DecodeError::BadUtf8)
        );
        // A byte vector whose declared length runs past the input.
        assert_eq!(
            decode_exact::<BoundedVec<u8, 8>>(&[4, 0, 0, 0, 1, 2]),
            Err(DecodeError::Truncated)
        );
        // A huge declared length with no data does not allocate it.
        let mut b = Vec::new();
        u32::MAX.encode(&mut b);
        assert_eq!(
            decode_exact::<BoundedVec<u8, { u32::MAX as usize }>>(&b),
            Err(DecodeError::Truncated)
        );
        assert_eq!(
            decode_exact::<BoundedVec<u64, { u32::MAX as usize }>>(&b),
            Err(DecodeError::Truncated)
        );
        let mut r = Reader::new(&[1, 2, 3]);
        assert_eq!(r.take(usize::MAX), Err(DecodeError::Truncated));
        assert_eq!(r.take(3), Ok(&[1u8, 2, 3][..]));
        assert_eq!(r.remaining(), 0);
    }
}
