//! [`StrBuf`] and [`StrRange`] (phase-1 design §4.3).

use crate::CapacityError;

/// A byte range inside a [`StrBuf`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct StrRange {
    /// Byte offset of the first byte.
    pub start: u32,
    /// Length in bytes.
    pub len: u32,
}

impl StrRange {
    /// One past the last byte (saturating).
    pub const fn end(self) -> u32 {
        self.start.saturating_add(self.len)
    }

    /// `true` when the range covers no bytes.
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// Append-only UTF-8 buffer that hands out [`StrRange`]s.
///
/// Strings are never moved or removed; replaced strings are only counted as waste
/// ([`mark_wasted`](StrBuf::mark_wasted)) until the owner rebuilds the buffer (e.g.
/// `Document::compact`). Total size is limited to `max_bytes` (at most `u32::MAX`).
#[derive(Clone, Debug, Default)]
pub struct StrBuf {
    buf: String,
    wasted: u32,
    max_bytes: u32,
}

impl StrBuf {
    /// An empty buffer limited to `u32::MAX` bytes. Does not allocate.
    pub const fn new() -> Self {
        Self::with_max_bytes(u32::MAX)
    }

    /// An empty buffer limited to `max_bytes` bytes. Does not allocate.
    pub const fn with_max_bytes(max_bytes: u32) -> Self {
        Self {
            buf: String::new(),
            wasted: 0,
            max_bytes,
        }
    }

    /// An empty buffer with room for `bytes` bytes, limited to `max_bytes`.
    pub fn with_capacity(bytes: usize, max_bytes: u32) -> Self {
        Self {
            buf: String::with_capacity(bytes.min(max_bytes as usize)),
            wasted: 0,
            max_bytes,
        }
    }

    fn check_room(&self, extra: usize) -> Result<u32, CapacityError> {
        let len = self.buf.len();
        let new_len = len.checked_add(extra).ok_or(CapacityError)?;
        if new_len > self.max_bytes as usize {
            return Err(CapacityError);
        }
        u32::try_from(len).map_err(|_| CapacityError)
    }

    /// Append `s` and return its range. Fails if the buffer would exceed its limit.
    pub fn push(&mut self, s: &str) -> Result<StrRange, CapacityError> {
        let start = self.check_room(s.len())?;
        self.buf.push_str(s);
        Ok(StrRange {
            start,
            len: s.len() as u32,
        })
    }

    /// Append `s` to the string at `range` and return the new range.
    ///
    /// If `range` ends at the end of the buffer the bytes are appended in place; otherwise the
    /// old string is copied to the end first and its old bytes are counted as waste. A range
    /// that does not lie in the buffer is treated as empty.
    pub fn extend_last(&mut self, range: StrRange, s: &str) -> Result<StrRange, CapacityError> {
        let in_buf = self
            .buf
            .get(range.start as usize..range.end() as usize)
            .is_some();
        if !in_buf || range.len == 0 {
            return self.push(s);
        }
        if range.end() as usize == self.buf.len() {
            self.check_room(s.len())?;
            self.buf.push_str(s);
            return Ok(StrRange {
                start: range.start,
                len: range.len + s.len() as u32,
            });
        }
        let total = (range.len as usize)
            .checked_add(s.len())
            .ok_or(CapacityError)?;
        let start = self.check_room(total)?;
        // `String::extend_from_within` is newer than the MSRV; this path is rare (appending to
        // a string that is not the last one), so one temporary copy is acceptable.
        let old = self.get(range).to_owned();
        self.buf.reserve(total);
        self.buf.push_str(&old);
        self.buf.push_str(s);
        self.mark_wasted(range);
        Ok(StrRange {
            start,
            len: total as u32,
        })
    }

    /// The string at `range`, or `""` if the range is not inside the buffer or does not fall
    /// on character boundaries.
    pub fn get(&self, range: StrRange) -> &str {
        self.buf
            .get(range.start as usize..range.end() as usize)
            .unwrap_or("")
    }

    /// Count the bytes of `range` as waste (they stay in the buffer until it is rebuilt).
    pub fn mark_wasted(&mut self, range: StrRange) {
        self.wasted = self.wasted.saturating_add(range.len);
    }

    /// Bytes counted as waste.
    pub const fn wasted(&self) -> u32 {
        self.wasted
    }

    /// Bytes stored, including waste.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// `true` when nothing has been stored.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The byte limit.
    pub const fn max_bytes(&self) -> u32 {
        self.max_bytes
    }

    /// Remove everything (keeping the allocation and the limit).
    pub fn clear(&mut self) {
        self.buf.clear();
        self.wasted = 0;
    }

    /// Release unused capacity.
    pub fn shrink_to_fit(&mut self) {
        self.buf.shrink_to_fit();
    }

    /// Bytes reserved on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.buf.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_get() {
        let mut b = StrBuf::new();
        let a = b.push("hello").unwrap();
        let c = b.push("").unwrap();
        let d = b.push("ไทย").unwrap();
        assert_eq!(b.get(a), "hello");
        assert_eq!(b.get(c), "");
        assert_eq!(b.get(d), "ไทย");
        assert_eq!(b.len(), 5 + 9);
        // Out of range and mid-character ranges give "".
        assert_eq!(b.get(StrRange { start: 100, len: 1 }), "");
        assert_eq!(b.get(StrRange { start: 6, len: 2 }), "");
        assert_eq!(
            b.get(StrRange {
                start: u32::MAX,
                len: u32::MAX
            }),
            ""
        );
    }

    #[test]
    fn extend_in_place() {
        let mut b = StrBuf::new();
        let _ = b.push("x").unwrap();
        let r = b.push("ab").unwrap();
        let r2 = b.extend_last(r, "cd").unwrap();
        assert_eq!(r2.start, r.start);
        assert_eq!(b.get(r2), "abcd");
        assert_eq!(b.len(), 5);
        assert_eq!(b.wasted(), 0);
    }

    #[test]
    fn extend_by_copy() {
        let mut b = StrBuf::new();
        let r = b.push("ab").unwrap();
        let other = b.push("zz").unwrap();
        let r2 = b.extend_last(r, "cd").unwrap();
        assert_ne!(r2.start, r.start);
        assert_eq!(b.get(r2), "abcd");
        assert_eq!(b.get(other), "zz");
        assert_eq!(b.wasted(), 2);
        assert_eq!(b.len(), 8);
    }

    #[test]
    fn extend_empty_and_invalid() {
        let mut b = StrBuf::new();
        let _ = b.push("abc").unwrap();
        let e = b.extend_last(StrRange::default(), "q").unwrap();
        assert_eq!(b.get(e), "q");
        let bad = b.extend_last(StrRange { start: 99, len: 3 }, "w").unwrap();
        assert_eq!(b.get(bad), "w");
        assert_eq!(b.wasted(), 0);
    }

    #[test]
    fn limit() {
        let mut b = StrBuf::with_max_bytes(4);
        let r = b.push("abc").unwrap();
        assert_eq!(b.push("de"), Err(CapacityError));
        let r = b.extend_last(r, "d").unwrap();
        assert_eq!(b.get(r), "abcd");
        assert_eq!(b.extend_last(r, "e"), Err(CapacityError));
        assert_eq!(b.push(""), Ok(StrRange { start: 4, len: 0 }));
        assert_eq!(b.max_bytes(), 4);
        b.clear();
        assert!(b.is_empty());
        let mut c = StrBuf::with_max_bytes(5);
        let r = c.push("ab").unwrap();
        let _ = c.push("c").unwrap();
        // Copy would need 2 + 2 more bytes: 3 + 4 > 5.
        assert_eq!(c.extend_last(r, "xy"), Err(CapacityError));
    }

    #[test]
    fn heap_and_shrink() {
        let mut b = StrBuf::with_capacity(64, 1000);
        assert!(b.heap_bytes() >= 64);
        let _ = b.push("a").unwrap();
        b.shrink_to_fit();
        assert!(b.heap_bytes() >= 1);
        assert_eq!(StrBuf::new().heap_bytes(), 0);
    }
}
