//! Bounds-checked big-endian reads over untrusted font data.
//!
//! Every read returns `Option`: a read that would leave the slice is `None`, never a panic.

/// A view of font bytes. Offsets are relative to the start of the view.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bytes<'a>(pub(crate) &'a [u8]);

impl<'a> Bytes<'a> {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn u8(&self, off: usize) -> Option<u8> {
        self.0.get(off).copied()
    }

    pub(crate) fn i8(&self, off: usize) -> Option<i8> {
        self.u8(off).map(|v| v as i8)
    }

    pub(crate) fn u16(&self, off: usize) -> Option<u16> {
        let b = self.0.get(off..off.checked_add(2)?)?;
        let mut a = [0u8; 2];
        a.copy_from_slice(b);
        Some(u16::from_be_bytes(a))
    }

    pub(crate) fn i16(&self, off: usize) -> Option<i16> {
        self.u16(off).map(|v| v as i16)
    }

    pub(crate) fn u32(&self, off: usize) -> Option<u32> {
        let b = self.0.get(off..off.checked_add(4)?)?;
        let mut a = [0u8; 4];
        a.copy_from_slice(b);
        Some(u32::from_be_bytes(a))
    }

    pub(crate) fn tag(&self, off: usize) -> Option<[u8; 4]> {
        let b = self.0.get(off..off.checked_add(4)?)?;
        let mut a = [0u8; 4];
        a.copy_from_slice(b);
        Some(a)
    }

    /// Sub-view from `off` to the end.
    pub(crate) fn from(&self, off: usize) -> Option<Bytes<'a>> {
        self.0.get(off..).map(Bytes)
    }

    /// Sub-view `off .. off + len`.
    pub(crate) fn range(&self, off: usize, len: usize) -> Option<Bytes<'a>> {
        self.0.get(off..off.checked_add(len)?).map(Bytes)
    }

    /// Sub-view at a 16-bit offset stored at `at` (relative to this view). A zero offset is `None`.
    pub(crate) fn offset16(&self, at: usize) -> Option<Bytes<'a>> {
        let off = self.u16(at)? as usize;
        if off == 0 {
            return None;
        }
        self.from(off)
    }

    /// Sub-view at a 32-bit offset stored at `at`. A zero offset is `None`.
    pub(crate) fn offset32(&self, at: usize) -> Option<Bytes<'a>> {
        let off = self.u32(at)? as usize;
        if off == 0 {
            return None;
        }
        self.from(off)
    }

    /// True if `count` records of `size` bytes starting at `off` fit in the view.
    pub(crate) fn fits(&self, off: usize, count: usize, size: usize) -> bool {
        count
            .checked_mul(size)
            .and_then(|n| n.checked_add(off))
            .is_some_and(|end| end <= self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::Bytes;

    #[test]
    fn reads_are_bounds_checked() {
        let b = Bytes(&[0x01, 0x02, 0x03, 0x04, 0x05]);
        assert_eq!(b.u16(0), Some(0x0102));
        assert_eq!(b.u32(1), Some(0x02030405));
        assert_eq!(b.u32(2), None);
        assert_eq!(b.u16(usize::MAX), None);
        assert_eq!(b.i16(3), Some(0x0405));
        assert!(b.range(4, 1).is_some());
        assert!(b.range(4, 2).is_none());
        assert!(b.fits(1, 2, 2));
        assert!(!b.fits(2, 2, 2));
        assert!(!b.fits(0, usize::MAX, 2));
    }
}
