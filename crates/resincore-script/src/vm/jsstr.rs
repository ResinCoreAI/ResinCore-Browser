//! String storage (phase-4 design §6.3, WP-VM2).
//!
//! A JavaScript string is a sequence of UTF-16 code units (lone surrogates included). The heap
//! keeps it in one of three forms:
//!
//! - **Latin-1**: every unit is ≤ 0xFF, one byte per unit;
//! - **UTF-16**: at least one unit is > 0xFF, two bytes per unit (shared `Rc`, so a matcher can
//!   hold the units without copying);
//! - **rope**: the concatenation of two other strings, made by `+` once the result is long.
//!   A rope is flattened (in place) the first time something needs contiguous units.
//!
//! Flat strings are canonical: a string that fits Latin-1 is always stored as Latin-1, so equal
//! strings have equal representations. Comparisons and hashing still work across forms.
//! [`StrView`] is the read-only view of a flat string's units.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;

use super::value::StrRef;

/// Concatenations shorter than this copy; longer ones make a rope.
pub(crate) const ROPE_MIN: usize = 256;
/// Appending to a rope whose right leaf is flat copies that leaf while it stays this short
/// (so `s += c` in a loop adds one rope node per chunk, not per character).
pub(crate) const ROPE_CHUNK: usize = 256;
/// A rope deeper than this is flattened when it is made, which bounds the explicit stacks of
/// flattening and marking and the memory held by rope nodes.
pub(crate) const ROPE_MAX_DEPTH: u16 = 1024;

/// Estimated bytes of one string cell beside its units.
pub(crate) const STR_CELL_BYTES: usize = 32;
/// Estimated bytes of the `Rc` header of UTF-16 units.
pub(crate) const RC_HEADER_BYTES: usize = 16;

/// A rope node: `left + right`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rope {
    pub(crate) left: StrRef,
    pub(crate) right: StrRef,
    /// Total code units.
    pub(crate) len: u32,
    /// 1 + the deeper child's depth (flat strings have depth 0).
    pub(crate) depth: u16,
    /// Every unit is ≤ 0xFF (both children are Latin-1).
    pub(crate) latin1: bool,
}

/// The units of a string.
pub(crate) enum StrData {
    Latin1(Box<[u8]>),
    Utf16(Rc<[u16]>),
    Rope(Rope),
}

impl StrData {
    /// Canonical storage for `units` (Latin-1 when every unit fits).
    pub(crate) fn from_units(units: &[u16]) -> StrData {
        if is_latin1(units) {
            StrData::Latin1(units.iter().map(|&u| u as u8).collect())
        } else {
            StrData::Utf16(units.into())
        }
    }

    /// Canonical storage for owned `units`.
    pub(crate) fn from_vec(units: Vec<u16>) -> StrData {
        if is_latin1(&units) {
            StrData::Latin1(units.iter().map(|&u| u as u8).collect())
        } else {
            StrData::Utf16(units.into())
        }
    }

    /// Canonical storage for a view.
    pub(crate) fn from_view(v: StrView<'_>) -> StrData {
        match v {
            StrView::Latin1(b) => StrData::Latin1(b.into_owned().into_boxed_slice()),
            StrView::Utf16(u) => StrData::from_units(&u),
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            StrData::Latin1(b) => b.len(),
            StrData::Utf16(u) => u.len(),
            StrData::Rope(r) => r.len as usize,
        }
    }

    pub(crate) fn is_latin1(&self) -> bool {
        match self {
            StrData::Latin1(_) => true,
            StrData::Utf16(_) => false,
            StrData::Rope(r) => r.latin1,
        }
    }

    pub(crate) fn depth(&self) -> u16 {
        match self {
            StrData::Rope(r) => r.depth,
            _ => 0,
        }
    }

    /// Estimated bytes of the units (a rope node holds none).
    pub(crate) fn unit_bytes(&self) -> usize {
        match self {
            StrData::Latin1(b) => b.len(),
            StrData::Utf16(u) => RC_HEADER_BYTES + u.len() * 2,
            StrData::Rope(_) => 0,
        }
    }

    /// The view of a flat string (`None` for a rope).
    pub(crate) fn flat_view(&self) -> Option<StrView<'_>> {
        match self {
            StrData::Latin1(b) => Some(StrView::Latin1(Cow::Borrowed(b))),
            StrData::Utf16(u) => Some(StrView::Utf16(Cow::Borrowed(u))),
            StrData::Rope(_) => None,
        }
    }
}

/// `true` if every unit fits Latin-1.
pub(crate) fn is_latin1(units: &[u16]) -> bool {
    units.iter().all(|&u| u <= 0xFF)
}

/// The code units of a flat string (or a copy of a rope's).
#[derive(Clone, Debug)]
pub(crate) enum StrView<'a> {
    Latin1(Cow<'a, [u8]>),
    Utf16(Cow<'a, [u16]>),
}

/// Iterator over a view's units.
pub(crate) enum UnitIter<'b> {
    Latin1(std::slice::Iter<'b, u8>),
    Utf16(std::slice::Iter<'b, u16>),
}

impl Iterator for UnitIter<'_> {
    type Item = u16;

    #[inline]
    fn next(&mut self) -> Option<u16> {
        match self {
            UnitIter::Latin1(it) => it.next().map(|&b| u16::from(b)),
            UnitIter::Utf16(it) => it.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            UnitIter::Latin1(it) => it.size_hint(),
            UnitIter::Utf16(it) => it.size_hint(),
        }
    }
}

impl DoubleEndedIterator for UnitIter<'_> {
    fn next_back(&mut self) -> Option<u16> {
        match self {
            UnitIter::Latin1(it) => it.next_back().map(|&b| u16::from(b)),
            UnitIter::Utf16(it) => it.next_back().copied(),
        }
    }
}

impl ExactSizeIterator for UnitIter<'_> {}

impl<'a> StrView<'a> {
    /// A view of UTF-16 units as given (not necessarily canonical).
    pub(crate) fn from_units(units: &'a [u16]) -> StrView<'a> {
        StrView::Utf16(Cow::Borrowed(units))
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            StrView::Latin1(b) => b.len(),
            StrView::Utf16(u) => u.len(),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub(crate) fn unit_at(&self, i: usize) -> Option<u16> {
        match self {
            StrView::Latin1(b) => b.get(i).map(|&x| u16::from(x)),
            StrView::Utf16(u) => u.get(i).copied(),
        }
    }

    pub(crate) fn iter(&self) -> UnitIter<'_> {
        match self {
            StrView::Latin1(b) => UnitIter::Latin1(b.iter()),
            StrView::Utf16(u) => UnitIter::Utf16(u.iter()),
        }
    }

    /// The units as UTF-16, keeping the borrow.
    pub(crate) fn into_units(self) -> Cow<'a, [u16]> {
        match self {
            StrView::Latin1(b) => Cow::Owned(b.iter().map(|&x| u16::from(x)).collect()),
            StrView::Utf16(u) => u,
        }
    }

    pub(crate) fn to_utf16(&self) -> Vec<u16> {
        self.iter().collect()
    }

    /// Append the units to `out`.
    pub(crate) fn push_to(&self, out: &mut Vec<u16>) {
        match self {
            StrView::Latin1(b) => out.extend(b.iter().map(|&x| u16::from(x))),
            StrView::Utf16(u) => out.extend_from_slice(u),
        }
    }

    /// Units `a..b` (clamped to the string).
    pub(crate) fn slice(&self, a: usize, b: usize) -> StrView<'_> {
        let n = self.len();
        let b = b.min(n);
        let a = a.min(b);
        match self {
            StrView::Latin1(x) => StrView::Latin1(Cow::Borrowed(x.get(a..b).unwrap_or(&[]))),
            StrView::Utf16(x) => StrView::Utf16(Cow::Borrowed(x.get(a..b).unwrap_or(&[]))),
        }
    }

    /// Code-unit order (`IsLessThan` on strings).
    pub(crate) fn cmp_units(&self, other: &StrView<'_>) -> Ordering {
        match (self, other) {
            // Byte order of Latin-1 equals code-unit order.
            (StrView::Latin1(a), StrView::Latin1(b)) => a.as_ref().cmp(b.as_ref()),
            (StrView::Utf16(a), StrView::Utf16(b)) => a.as_ref().cmp(b.as_ref()),
            _ => self.iter().cmp(other.iter()),
        }
    }

    /// Whether `needle` occurs at `at`.
    pub(crate) fn matches_at(&self, needle: &StrView<'_>, at: usize) -> bool {
        let n = needle.len();
        let Some(end) = at.checked_add(n) else {
            return false;
        };
        if end > self.len() {
            return false;
        }
        match (self, needle) {
            (StrView::Latin1(h), StrView::Latin1(x)) => h.get(at..end) == Some(x.as_ref()),
            (StrView::Utf16(h), StrView::Utf16(x)) => h.get(at..end) == Some(x.as_ref()),
            _ => self.slice(at, end).iter().eq(needle.iter()),
        }
    }

    /// The first index ≥ `from` where `needle` occurs.
    pub(crate) fn find(&self, needle: &StrView<'_>, from: usize) -> Option<usize> {
        let (h, n) = (self.len(), needle.len());
        if n == 0 {
            return (from <= h).then_some(from);
        }
        if n > h {
            return None;
        }
        let last = h - n;
        let first = needle.unit_at(0)?;
        match (self, needle) {
            (StrView::Latin1(hb), StrView::Latin1(nb)) => {
                let f = u8::try_from(first).ok()?;
                let mut i = from;
                while i <= last {
                    let off = hb.get(i..=last)?.iter().position(|&b| b == f)?;
                    i += off;
                    if hb.get(i..i + n) == Some(nb.as_ref()) {
                        return Some(i);
                    }
                    i += 1;
                }
                None
            }
            (StrView::Utf16(hu), StrView::Utf16(nu)) => {
                let mut i = from;
                while i <= last {
                    let off = hu.get(i..=last)?.iter().position(|&u| u == first)?;
                    i += off;
                    if hu.get(i..i + n) == Some(nu.as_ref()) {
                        return Some(i);
                    }
                    i += 1;
                }
                None
            }
            _ => (from..=last).find(|&i| self.matches_at(needle, i)),
        }
    }

    /// The last index ≤ `from` where `needle` occurs.
    pub(crate) fn rfind(&self, needle: &StrView<'_>, from: usize) -> Option<usize> {
        let (h, n) = (self.len(), needle.len());
        if n > h {
            return None;
        }
        let start = from.min(h - n);
        (0..=start).rev().find(|&i| self.matches_at(needle, i))
    }

    /// Feed the units to `h` in a form that does not depend on the representation.
    pub(crate) fn hash_into(&self, h: &mut impl Hasher) {
        let mut buf = [0u8; 128];
        let mut fill = 0;
        for u in self.iter() {
            let [a, b] = u.to_le_bytes();
            if let Some(s) = buf.get_mut(fill..fill + 2) {
                s.copy_from_slice(&[a, b]);
            }
            fill += 2;
            if fill == buf.len() {
                h.write(&buf);
                fill = 0;
            }
        }
        h.write(buf.get(..fill).unwrap_or(&[]));
        h.write_usize(self.len());
    }

    /// The hash of the units under `state`.
    pub(crate) fn hash_with(&self, state: &impl BuildHasher) -> u64 {
        let mut h = state.build_hasher();
        self.hash_into(&mut h);
        h.finish()
    }
}

impl PartialEq for StrView<'_> {
    fn eq(&self, other: &StrView<'_>) -> bool {
        if self.len() != other.len() {
            return false;
        }
        match (self, other) {
            (StrView::Latin1(a), StrView::Latin1(b)) => a == b,
            (StrView::Utf16(a), StrView::Utf16(b)) => a == b,
            _ => self.iter().eq(other.iter()),
        }
    }
}

impl Eq for StrView<'_> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::RandomState;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn canonical_storage() {
        assert!(matches!(
            StrData::from_units(&u("héllo")),
            StrData::Latin1(_)
        ));
        assert!(matches!(
            StrData::from_units(&u("h€llo")),
            StrData::Utf16(_)
        ));
        assert!(matches!(StrData::from_units(&[0xD800]), StrData::Utf16(_)));
    }

    #[test]
    fn views_compare_across_forms() {
        let a = u("abc\u{e9}");
        let lat = StrData::from_units(&a);
        let lv = lat.flat_view().unwrap_or(StrView::from_units(&[]));
        let wv = StrView::from_units(&a);
        assert_eq!(lv, wv);
        let s = RandomState::new();
        assert_eq!(lv.hash_with(&s), wv.hash_with(&s));
        assert_eq!(lv.cmp_units(&wv), Ordering::Equal);
        let big = u("abd");
        assert_eq!(lv.cmp_units(&StrView::from_units(&big)), Ordering::Less);
        assert_eq!(lv.find(&StrView::from_units(&u("c\u{e9}")), 0), Some(2));
        assert_eq!(wv.find(&StrView::Latin1(Cow::Borrowed(b"bc")), 0), Some(1));
        assert_eq!(lv.rfind(&StrView::from_units(&u("a")), 9), Some(0));
        assert_eq!(lv.find(&StrView::from_units(&u("")), 4), Some(4));
        assert_eq!(lv.find(&StrView::from_units(&u("")), 5), None);
    }

    #[test]
    fn long_hash_is_stable() {
        let a: Vec<u16> = (0..1000).map(|i| (i % 200) as u16).collect();
        let s = RandomState::new();
        let lat = StrData::from_units(&a);
        let lv = lat.flat_view().unwrap_or(StrView::from_units(&[]));
        assert_eq!(lv.hash_with(&s), StrView::from_units(&a).hash_with(&s));
    }
}
