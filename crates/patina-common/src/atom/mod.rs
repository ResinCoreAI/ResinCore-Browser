//! Interned names: [`Atom`], the static [`atoms`] and the per-document [`AtomTable`]
//! (phase-1 design §4.1, ADR 0014).

use core::fmt;

use crate::CapacityError;
use crate::hash::{displace, hash_bytes};
use crate::strbuf::{StrBuf, StrRange};

mod generated;

pub use generated::atoms;

/// Number of static atoms (including [`Atom::EMPTY`]).
pub const STATIC_ATOM_COUNT: usize = generated::STRINGS.len();

const DYNAMIC_BIT: u32 = 1 << 31;

/// An interned name: bit 31 = 0 → static atom (index in the generated table),
/// bit 31 = 1 → dynamic atom (index in the [`AtomTable`] that issued it).
///
/// Static atoms compare equal across documents. Dynamic atoms are only meaningful together
/// with the table that issued them (ADR 0014).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Atom(u32);

impl Atom {
    /// `""`, static atom number 0.
    pub const EMPTY: Atom = Atom(0);

    /// `true` for static atoms.
    pub const fn is_static(self) -> bool {
        self.0 & DYNAMIC_BIT == 0
    }

    /// The raw value (stable only within one build; never persist it).
    pub const fn to_raw(self) -> u32 {
        self.0
    }

    /// The static atom for `s`, if `s` is in `data/atoms.txt` (exact, case-sensitive match).
    /// One hash and one string comparison; never touches the heap.
    pub fn from_static_str(s: &str) -> Option<Atom> {
        let disp: &[u16] = &generated::DISP;
        let slots: &[u16] = &generated::SLOTS;
        let h = hash_bytes(generated::SEED, s.as_bytes());
        let bucket = (h as usize) & disp.len().wrapping_sub(1);
        let d = *disp.get(bucket)?;
        let slot = (displace(h, d) as usize) & slots.len().wrapping_sub(1);
        let index = *slots.get(slot)?;
        let candidate = generated::STRINGS.get(usize::from(index))?;
        (*candidate == s).then_some(Atom(u32::from(index)))
    }

    /// The string of a static atom; `None` for dynamic atoms.
    pub fn as_static_str(self) -> Option<&'static str> {
        if self.is_static() {
            generated::STRINGS.get(self.0 as usize).copied()
        } else {
            None
        }
    }

    const fn dynamic_index(self) -> Option<u32> {
        if self.is_static() {
            None
        } else {
            Some(self.0 & !DYNAMIC_BIT)
        }
    }
}

impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_static_str() {
            Some(s) => write!(f, "Atom({s:?})"),
            None => write!(f, "Atom(dyn#{})", self.0 & !DYNAMIC_BIT),
        }
    }
}

/// Default for [`AtomTable::with_limits`] `max_atoms`.
pub const DEFAULT_MAX_ATOMS: u32 = 1_000_000;
/// Default for [`AtomTable::with_limits`] `max_atom_bytes`.
pub const DEFAULT_MAX_ATOM_BYTES: u32 = 65_536;

const DYN_SEED: u32 = 0x5041_5449; // "PATI"
/// Longest probe sequence for a dynamic atom. Inserts that cannot find a slot within this many
/// probes (collision flooding) grow the index a bounded number of times and then fail.
const MAX_PROBES: usize = 32;
const MIN_INDEX: usize = 16;

/// Table of dynamic atoms owned by one document (ADR 0014).
///
/// Interning checks the static table first, so static names never allocate. Each table is
/// limited in atom count and atom length; exceeding a limit returns [`CapacityError`].
#[derive(Clone, Debug)]
pub struct AtomTable {
    blob: StrBuf,
    spans: Vec<StrRange>,
    /// Open-addressing index: `0` = empty, otherwise dynamic index + 1.
    index: Vec<u32>,
    max_atoms: u32,
    max_atom_bytes: u32,
}

impl Default for AtomTable {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomTable {
    /// An empty table with the default limits. Does not allocate.
    pub const fn new() -> Self {
        Self {
            blob: StrBuf::new(),
            spans: Vec::new(),
            index: Vec::new(),
            max_atoms: DEFAULT_MAX_ATOMS,
            max_atom_bytes: DEFAULT_MAX_ATOM_BYTES,
        }
    }

    /// An empty table holding at most `max_atoms` dynamic atoms of at most `max_atom_bytes`
    /// bytes each. Does not allocate.
    pub fn with_limits(max_atoms: u32, max_atom_bytes: u32) -> Self {
        Self {
            max_atoms: max_atoms.min(DYNAMIC_BIT - 1),
            max_atom_bytes,
            ..Self::new()
        }
    }

    /// Intern `s` exactly as given (callers lowercase HTML names first): the static atom if
    /// there is one, otherwise this table's dynamic atom, creating it if needed.
    pub fn intern(&mut self, s: &str) -> Result<Atom, CapacityError> {
        if let Some(a) = Atom::from_static_str(s) {
            return Ok(a);
        }
        let h = hash_bytes(DYN_SEED, s.as_bytes());
        if let Some(i) = self.find(h, s) {
            return Ok(Atom(DYNAMIC_BIT | i));
        }
        if s.len() > self.max_atom_bytes as usize || self.spans.len() >= self.max_atoms as usize {
            return Err(CapacityError);
        }
        let new_index = self.spans.len() as u32;
        // Keep the load factor at or below 1/2.
        if (self.spans.len() + 1) * 2 > self.index.len() {
            let cap = (self.index.len() * 2).max(MIN_INDEX);
            if !self.rebuild(cap) {
                return Err(CapacityError);
            }
        }
        let slot = match self.free_slot(h) {
            Some(slot) => slot,
            None => {
                // Probe sequence full: grow once more, but only while the index stays within
                // a constant factor of the atom count (bounded memory under flooding).
                let cap = self.index.len() * 2;
                if cap > 8 * (self.spans.len() + 1).max(MIN_INDEX) || !self.rebuild(cap) {
                    return Err(CapacityError);
                }
                self.free_slot(h).ok_or(CapacityError)?
            }
        };
        let range = self.blob.push(s)?;
        self.spans.push(range);
        if let Some(e) = self.index.get_mut(slot) {
            *e = new_index + 1;
        }
        Ok(Atom(DYNAMIC_BIT | new_index))
    }

    /// The atom for `s` if it is static or already in this table. Never adds an entry.
    pub fn get(&self, s: &str) -> Option<Atom> {
        if let Some(a) = Atom::from_static_str(s) {
            return Some(a);
        }
        let h = hash_bytes(DYN_SEED, s.as_bytes());
        self.find(h, s).map(|i| Atom(DYNAMIC_BIT | i))
    }

    /// The string for `atom`. An atom this table did not issue resolves to `""` (and trips a
    /// debug assertion): a logic error must not crash the process.
    pub fn resolve(&self, atom: Atom) -> &str {
        match atom.dynamic_index() {
            None => atom.as_static_str().unwrap_or(""),
            Some(i) => match self.spans.get(i as usize) {
                Some(r) => self.blob.get(*r),
                None => {
                    debug_assert!(false, "atom {atom:?} was not issued by this table");
                    ""
                }
            },
        }
    }

    /// `true` if `atom` is static or was issued by this table (its index is in range).
    pub fn contains(&self, atom: Atom) -> bool {
        match atom.dynamic_index() {
            None => (atom.0 as usize) < STATIC_ATOM_COUNT,
            Some(i) => (i as usize) < self.spans.len(),
        }
    }

    /// Number of dynamic atoms.
    pub fn dynamic_len(&self) -> usize {
        self.spans.len()
    }

    /// Bytes reserved on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.blob.heap_bytes()
            + self.spans.capacity() * core::mem::size_of::<StrRange>()
            + self.index.capacity() * core::mem::size_of::<u32>()
    }

    /// Release unused capacity of the string storage (the index keeps its size).
    pub fn shrink_to_fit(&mut self) {
        self.blob.shrink_to_fit();
        self.spans.shrink_to_fit();
    }

    /// Probe positions for hash `h` in an index of `len` slots (a power of two). Triangular
    /// probing visits every slot of a power-of-two table.
    fn probes(h: u32, len: usize) -> impl Iterator<Item = usize> {
        let mask = len.wrapping_sub(1);
        let start = h as usize;
        (0..MAX_PROBES.min(len)).map(move |i| start.wrapping_add(i * (i + 1) / 2) & mask)
    }

    fn find(&self, h: u32, s: &str) -> Option<u32> {
        if self.index.is_empty() {
            return None;
        }
        for p in Self::probes(h, self.index.len()) {
            let e = *self.index.get(p)?;
            if e == 0 {
                return None;
            }
            let i = e - 1;
            if let Some(r) = self.spans.get(i as usize) {
                if r.len as usize == s.len() && self.blob.get(*r) == s {
                    return Some(i);
                }
            }
        }
        None
    }

    fn free_slot(&self, h: u32) -> Option<usize> {
        Self::probes(h, self.index.len()).find(|&p| self.index.get(p) == Some(&0))
    }

    /// Re-insert every atom into a fresh index of `cap` slots. Leaves the table unchanged and
    /// returns `false` if some atom cannot be placed within the probe limit.
    fn rebuild(&mut self, cap: usize) -> bool {
        let mut fresh = vec![0u32; cap];
        for (i, r) in self.spans.iter().enumerate() {
            let h = hash_bytes(DYN_SEED, self.blob.get(*r).as_bytes());
            let Some(p) = Self::probes(h, cap).find(|&p| fresh.get(p) == Some(&0)) else {
                return false;
            };
            if let Some(e) = fresh.get_mut(p) {
                *e = i as u32 + 1;
            }
        }
        self.index = fresh;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_static_zero() {
        assert_eq!(Atom::from_static_str(""), Some(Atom::EMPTY));
        assert_eq!(Atom::EMPTY.as_static_str(), Some(""));
        assert!(Atom::EMPTY.is_static());
        assert_eq!(Atom::EMPTY.to_raw(), 0);
    }

    #[test]
    fn dynamic_round_trip() {
        let mut t = AtomTable::new();
        let a = t.intern("x-custom-element").unwrap();
        assert!(!a.is_static());
        assert_eq!(t.intern("x-custom-element").unwrap(), a);
        assert_eq!(t.get("x-custom-element"), Some(a));
        assert_eq!(t.get("x-other"), None);
        assert_eq!(t.resolve(a), "x-custom-element");
        assert_eq!(a.as_static_str(), None);
        assert_eq!(t.dynamic_len(), 1);
        assert!(t.contains(a));
        assert!(format!("{a:?}").contains("dyn#0"));
    }

    #[test]
    fn many_dynamic_atoms() {
        let mut t = AtomTable::new();
        let atoms: Vec<Atom> = (0..5000)
            .map(|i| t.intern(&format!("name{i}")).unwrap())
            .collect();
        for (i, a) in atoms.iter().enumerate() {
            assert_eq!(t.resolve(*a), format!("name{i}"));
            assert_eq!(t.get(&format!("name{i}")), Some(*a));
        }
        assert_eq!(t.dynamic_len(), 5000);
    }

    #[test]
    fn limits() {
        let mut t = AtomTable::with_limits(2, 4);
        assert_eq!(t.intern("toolong"), Err(CapacityError));
        let a = t.intern("aaaa").unwrap();
        let b = t.intern("bbb").unwrap();
        assert_ne!(a, b);
        assert_eq!(t.intern("ccc"), Err(CapacityError));
        // Existing and static atoms still work at the limit.
        assert_eq!(t.intern("aaaa"), Ok(a));
        assert!(t.intern("div").unwrap().is_static());
        // Static names are never limited by length or count.
        let mut z = AtomTable::with_limits(0, 0);
        assert!(z.intern("blockquote").is_ok());
    }

    #[test]
    fn foreign_atom_resolves_empty_in_release() {
        let mut other = AtomTable::new();
        let a = other.intern("only-here").unwrap();
        let t = AtomTable::new();
        assert!(!t.contains(a));
        if !cfg!(debug_assertions) {
            assert_eq!(t.resolve(a), "");
        }
    }
}
