//! LSB-first bit reader over a byte slice (RFC 7932 §2: bits are packed starting with the
//! least significant bit of each byte).

use crate::BrotliError;

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    /// Next byte of `data` not yet in `buf`.
    pos: usize,
    /// Buffered bits, least significant first.
    buf: u64,
    /// Number of valid bits in `buf` (always whole bytes plus the unread part of one byte).
    n: u32,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Bits<'a> {
        Bits {
            data,
            pos: 0,
            buf: 0,
            n: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.n <= 56 {
            let Some(&b) = self.data.get(self.pos) else {
                break;
            };
            self.buf |= u64::from(b) << self.n;
            self.n += 8;
            self.pos += 1;
        }
    }

    /// Reads `k` bits (`k <= 32`).
    #[inline]
    pub(crate) fn read(&mut self, k: u32) -> Result<u32, BrotliError> {
        if k == 0 {
            return Ok(0);
        }
        if self.n < k {
            self.refill();
            if self.n < k {
                return Err(BrotliError::UnexpectedEof);
            }
        }
        let v = (self.buf & ((1u64 << k) - 1)) as u32;
        self.buf >>= k;
        self.n -= k;
        Ok(v)
    }

    /// The next 15 bits (zero-padded past the end of the input) without consuming them, and
    /// how many of them are real input.
    #[inline]
    pub(crate) fn peek15(&mut self) -> (u32, u32) {
        if self.n < 15 {
            self.refill();
        }
        ((self.buf & 0x7FFF) as u32, self.n)
    }

    /// Drops `k` bits that [`Bits::peek15`] showed (`k <= available`).
    #[inline]
    pub(crate) fn consume(&mut self, k: u32) -> Result<(), BrotliError> {
        if k > self.n {
            return Err(BrotliError::UnexpectedEof);
        }
        self.buf >>= k;
        self.n -= k;
        Ok(())
    }

    /// Skips to the next byte boundary; the skipped padding bits must be zero.
    pub(crate) fn align(&mut self) -> Result<(), BrotliError> {
        let pad = self.n % 8;
        if self.read(pad)? != 0 {
            return Err(BrotliError::BadPadding);
        }
        Ok(())
    }

    /// Copies `len` bytes to `out` (the reader must be byte aligned).
    pub(crate) fn copy_bytes(
        &mut self,
        mut len: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), BrotliError> {
        while len > 0 && self.n >= 8 {
            out.push(self.buf as u8);
            self.buf >>= 8;
            self.n -= 8;
            len -= 1;
        }
        if len == 0 {
            return Ok(());
        }
        // `buf` is empty now: copy straight from the input.
        let end = self
            .pos
            .checked_add(len)
            .ok_or(BrotliError::UnexpectedEof)?;
        let src = self
            .data
            .get(self.pos..end)
            .ok_or(BrotliError::UnexpectedEof)?;
        out.extend_from_slice(src);
        self.pos = end;
        Ok(())
    }

    /// Skips `len` bytes (the reader must be byte aligned).
    pub(crate) fn skip_bytes(&mut self, mut len: usize) -> Result<(), BrotliError> {
        while len > 0 && self.n >= 8 {
            self.buf >>= 8;
            self.n -= 8;
            len -= 1;
        }
        let end = self
            .pos
            .checked_add(len)
            .ok_or(BrotliError::UnexpectedEof)?;
        if end > self.data.len() {
            return Err(BrotliError::UnexpectedEof);
        }
        self.pos = end;
        Ok(())
    }

    /// Bytes of input used so far, counting a partly read byte as used.
    pub(crate) fn consumed(&self) -> usize {
        self.pos - (self.n / 8) as usize
    }
}
