//! Wire encoding (phase-3 design §12.1): little-endian, length-prefixed, every collection
//! bounded by its type, no trailing bytes, unknown enum tags rejected.

use std::fmt;

/// A value that can be written in the wire format.
pub trait Encode {
    /// Appends the encoding of `self` to `out`.
    fn encode(&self, out: &mut Vec<u8>);
}

/// A value that can be read from the wire format. Implementations never panic, never recurse
/// over input depth, and never allocate more than the remaining input allows.
pub trait Decode: Sized {
    /// Reads one value, advancing `r`.
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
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
        self.bytes.len() - self.pos
    }

    /// Takes the next `n` bytes.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.remaining() {
            return Err(DecodeError::Truncated);
        }
        let s = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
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

macro_rules! int_codec {
    ($($t:ty),*) => {$(
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
        impl Decode for $t {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                let b = r.take(std::mem::size_of::<$t>())?;
                let mut a = [0u8; std::mem::size_of::<$t>()];
                a.copy_from_slice(b);
                Ok(<$t>::from_le_bytes(a))
            }
        }
    )*};
}

int_codec!(u8, u16, u32, u64, i32, i64);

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
        (self.0.len() as u32).encode(out);
        out.extend_from_slice(self.0.as_bytes());
    }
}

impl<const N: usize> Decode for BoundedString<N> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = u32::decode(r)? as usize;
        if len > N {
            return Err(DecodeError::TooLong);
        }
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
        (self.0.len() as u32).encode(out);
        for x in &self.0 {
            x.encode(out);
        }
    }
}

impl<T: Decode, const N: usize> Decode for BoundedVec<T, N> {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = u32::decode(r)? as usize;
        if len > N {
            return Err(DecodeError::TooLong);
        }
        // Every element takes at least one byte, so the capacity is bounded by the input.
        let mut v = Vec::with_capacity(len.min(r.remaining()));
        for _ in 0..len {
            v.push(T::decode(r)?);
        }
        Ok(Self(v))
    }
}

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
        round(u64::MAX);
        round(true);
        round(Some(7u16));
        round(None::<u16>);
        round(BoundedString::<8>::new("ไทย").unwrap_or_default());
        round(BoundedVec::<u32, 4>::new(vec![1, 2, 3]).unwrap_or_default());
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
        assert_eq!(decode_exact::<u32>(&[1, 2]), Err(DecodeError::Truncated));
        assert_eq!(decode_exact::<u8>(&[1, 2]), Err(DecodeError::TrailingBytes));
        // A huge declared length with no data does not allocate it.
        let mut b = Vec::new();
        u32::MAX.encode(&mut b);
        assert_eq!(
            decode_exact::<BoundedVec<u8, { u32::MAX as usize }>>(&b),
            Err(DecodeError::Truncated)
        );
    }
}
