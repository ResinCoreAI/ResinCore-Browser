//! Little-endian payload encoding shared by every table.
//!
//! Integers are fixed width, little-endian. Byte strings and strings are a `u32` length
//! followed by the bytes; every read checks the length against both the bytes left and a
//! caller-given cap before allocating, so a hostile payload cannot make the reader allocate
//! more than the payload's own size.

use crate::StoreError;

/// Appends encoded fields to a byte buffer.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// An empty writer.
    pub fn new() -> Writer {
        Writer { buf: Vec::new() }
    }

    /// The bytes written so far.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Empties the writer, keeping its buffer.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Consumes the writer, returning its bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Writes one byte.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Writes a boolean as one byte (0 or 1).
    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    /// Writes a `u16`.
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes a `u32`.
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes a `u64`.
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes an `i32`.
    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes an `i64`.
    pub fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Writes an optional `i64` as a presence byte and the value.
    pub fn opt_i64(&mut self, v: Option<i64>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.i64(x);
            }
            None => self.u8(0),
        }
    }

    /// Writes an optional `u64` as a presence byte and the value.
    pub fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.u64(x);
            }
            None => self.u8(0),
        }
    }

    /// Writes a length-prefixed byte string, refusing one longer than `max`.
    pub fn bytes(&mut self, v: &[u8], max: usize, what: &'static str) -> Result<(), StoreError> {
        if v.len() > max {
            return Err(StoreError::ValueTooLarge(what));
        }
        let len = u32::try_from(v.len()).map_err(|_| StoreError::ValueTooLarge(what))?;
        self.u32(len);
        self.buf.extend_from_slice(v);
        Ok(())
    }

    /// Writes a length-prefixed UTF-8 string, refusing one longer than `max` bytes.
    pub fn str(&mut self, v: &str, max: usize, what: &'static str) -> Result<(), StoreError> {
        self.bytes(v.as_bytes(), max, what)
    }
}

/// Reads fields back from a payload; every method fails instead of reading past the end.
#[derive(Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `data`.
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }

    /// Bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// Fails unless every byte was read (trailing bytes mean a malformed record).
    pub fn finish(&self) -> Result<(), StoreError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(StoreError::Malformed("trailing bytes"))
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], StoreError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(StoreError::Malformed("length overflow"))?;
        let s = self
            .data
            .get(self.pos..end)
            .ok_or(StoreError::Malformed("truncated field"))?;
        self.pos = end;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], StoreError> {
        let s = self.take(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(s);
        Ok(a)
    }

    /// Reads one byte.
    pub fn u8(&mut self) -> Result<u8, StoreError> {
        Ok(self.array::<1>()?[0])
    }

    /// Reads a boolean; any byte other than 0 or 1 is malformed.
    pub fn bool(&mut self) -> Result<bool, StoreError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(StoreError::Malformed("bad boolean")),
        }
    }

    /// Reads a `u16`.
    pub fn u16(&mut self) -> Result<u16, StoreError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    /// Reads a `u32`.
    pub fn u32(&mut self) -> Result<u32, StoreError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// Reads a `u64`.
    pub fn u64(&mut self) -> Result<u64, StoreError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    /// Reads an `i32`.
    pub fn i32(&mut self) -> Result<i32, StoreError> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    /// Reads an `i64`.
    pub fn i64(&mut self) -> Result<i64, StoreError> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    /// Reads an optional `i64` written by [`Writer::opt_i64`].
    pub fn opt_i64(&mut self) -> Result<Option<i64>, StoreError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.i64()?)),
            _ => Err(StoreError::Malformed("bad option tag")),
        }
    }

    /// Reads an optional `u64` written by [`Writer::opt_u64`].
    pub fn opt_u64(&mut self) -> Result<Option<u64>, StoreError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u64()?)),
            _ => Err(StoreError::Malformed("bad option tag")),
        }
    }

    /// Reads a length-prefixed byte string of at most `max` bytes, borrowing it.
    pub fn bytes_ref(&mut self, max: usize) -> Result<&'a [u8], StoreError> {
        let len = usize::try_from(self.u32()?).map_err(|_| StoreError::Malformed("length"))?;
        if len > max {
            return Err(StoreError::Malformed("field over its cap"));
        }
        self.take(len)
    }

    /// Reads a length-prefixed byte string of at most `max` bytes.
    pub fn bytes(&mut self, max: usize) -> Result<Vec<u8>, StoreError> {
        Ok(self.bytes_ref(max)?.to_vec())
    }

    /// Reads a length-prefixed UTF-8 string of at most `max` bytes.
    pub fn str(&mut self, max: usize) -> Result<String, StoreError> {
        let b = self.bytes_ref(max)?;
        core::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| StoreError::Malformed("invalid UTF-8"))
    }

    /// Reads a `u32` count of at most `max` items whose encoding takes at least `min_item`
    /// bytes each, so a hostile count cannot reserve more memory than the payload holds.
    pub fn count(&mut self, max: usize, min_item: usize) -> Result<usize, StoreError> {
        let n = usize::try_from(self.u32()?).map_err(|_| StoreError::Malformed("count"))?;
        if n > max {
            return Err(StoreError::Malformed("count over its cap"));
        }
        if n.saturating_mul(min_item.max(1)) > self.remaining() {
            return Err(StoreError::Malformed("count larger than the payload"));
        }
        Ok(n)
    }
}

/// Truncates `s` to at most `max` bytes at a character boundary (for page-controlled text such
/// as titles, which are clipped rather than refused).
pub fn clip_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bounds() {
        let mut w = Writer::new();
        w.u8(7);
        w.bool(true);
        w.u32(0xDEAD_BEEF);
        w.i64(-5);
        w.opt_i64(None);
        w.opt_u64(Some(9));
        w.str("สวัสดี", 64, "s").unwrap();
        assert!(w.str("toolong", 3, "s").is_err());
        let b = w.into_bytes();
        let mut r = Reader::new(&b);
        assert_eq!(r.u8().unwrap(), 7);
        assert!(r.bool().unwrap());
        assert_eq!(r.u32().unwrap(), 0xDEAD_BEEF);
        assert_eq!(r.i64().unwrap(), -5);
        assert_eq!(r.opt_i64().unwrap(), None);
        assert_eq!(r.opt_u64().unwrap(), Some(9));
        assert_eq!(r.str(64).unwrap(), "สวัสดี");
        r.finish().unwrap();
        assert!(r.u8().is_err());
    }

    #[test]
    fn hostile_lengths_fail() {
        let mut r = Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 1, 2]);
        assert!(r.bytes(usize::MAX).is_err());
        let mut r = Reader::new(&[3, 0, 0, 0, 1, 2]);
        assert!(r.bytes(10).is_err());
        let mut r = Reader::new(&[200, 0, 0, 0, 1, 2]);
        assert!(r.count(1000, 1).is_err());
        let mut r = Reader::new(&[2, 0, 0, 0, 0xC3, 0x28]);
        assert!(r.str(10).is_err());
    }

    #[test]
    fn clip_keeps_char_boundaries() {
        assert_eq!(clip_str("abc", 10), "abc");
        assert_eq!(clip_str("กขค", 4), "ก");
        assert_eq!(clip_str("กขค", 2), "");
    }
}
