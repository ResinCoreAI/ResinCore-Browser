//! Character sets as sorted, disjoint, non-adjacent inclusive ranges of code points, and the
//! Unicode lookups behind them (`Canonicalize`, `\p{…}`).

use super::tables;

/// The largest code point.
pub(crate) const MAX_CP: u32 = 0x10_FFFF;

/// A set of code points.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CharSet {
    ranges: Vec<(u32, u32)>,
}

impl CharSet {
    pub(crate) fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    pub(crate) fn from_ranges(r: &[(u32, u32)]) -> Self {
        let mut s = Self { ranges: r.to_vec() };
        s.normalize();
        s
    }

    pub(crate) fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    pub(crate) fn add(&mut self, a: u32, b: u32) {
        self.ranges.push((a, b));
    }

    pub(crate) fn add_set(&mut self, o: &CharSet) {
        self.ranges.extend_from_slice(&o.ranges);
    }

    /// Sort and merge; call after `add`.
    pub(crate) fn normalize(&mut self) {
        self.ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(self.ranges.len());
        for &(a, b) in &self.ranges {
            match out.last_mut() {
                Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
                _ => out.push((a, b)),
            }
        }
        self.ranges = out;
    }

    pub(crate) fn contains(&self, c: u32) -> bool {
        self.ranges
            .binary_search_by(|&(a, b)| {
                if c < a {
                    std::cmp::Ordering::Greater
                } else if c > b {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }

    /// The complement within `0..=max`.
    pub(crate) fn complement(&self, max: u32) -> CharSet {
        let mut out = Vec::with_capacity(self.ranges.len() + 1);
        let mut next = 0u32;
        for &(a, b) in &self.ranges {
            if a > max {
                break;
            }
            if a > next {
                out.push((next, a - 1));
            }
            next = b.saturating_add(1);
        }
        if next <= max {
            out.push((next, max));
        }
        CharSet { ranges: out }
    }

    /// `{ Canonicalize(c) | c ∈ self }`: code points that canonicalize to themselves stay;
    /// the others are replaced by their canonical form.
    pub(crate) fn canonicalize(&self, unicode: bool) -> CharSet {
        let mut out = CharSet::new();
        let mut moved: Vec<(u32, u32)> = Vec::new();
        let mut visit = |from: u32, to: u32| {
            if self.contains(from) {
                moved.push((from, to));
            }
        };
        if unicode {
            for &(a, b) in tables::CANON_UNICODE.iter() {
                visit(a, b);
            }
        } else {
            for &(a, b) in tables::CANON_LEGACY.iter() {
                visit(u32::from(a), u32::from(b));
            }
        }
        // self minus the moved code points, then their images.
        let mut cut = moved.iter().map(|m| m.0).peekable();
        for &(a, b) in &self.ranges {
            let mut lo = a;
            while let Some(&m) = cut.peek() {
                if m > b {
                    break;
                }
                cut.next();
                if m > lo {
                    out.add(lo, m - 1);
                }
                lo = m + 1;
            }
            if lo <= b {
                out.add(lo, b);
            }
        }
        for &(_, to) in &moved {
            out.add(to, to);
        }
        out.normalize();
        out
    }
}

/// `Canonicalize(rer, ch)` for the `i` flag.
pub(crate) fn canonicalize(c: u32, unicode: bool) -> u32 {
    if unicode {
        match tables::CANON_UNICODE.binary_search_by_key(&c, |p| p.0) {
            Ok(i) => tables::CANON_UNICODE[i].1,
            Err(_) => c,
        }
    } else {
        if c > 0xFFFF {
            return c;
        }
        if c < 128 {
            return if (u32::from(b'a')..=u32::from(b'z')).contains(&c) {
                c - 32
            } else {
                c
            };
        }
        match tables::CANON_LEGACY.binary_search_by_key(&(c as u16), |p| p.0) {
            Ok(i) => u32::from(tables::CANON_LEGACY[i].1),
            Err(_) => c,
        }
    }
}

#[cfg(test)]
fn in_ranges<T: Copy>(table: &[(u32, u32, T)], c: u32) -> Option<T> {
    table
        .binary_search_by(|&(a, b, _)| {
            if c < a {
                std::cmp::Ordering::Greater
            } else if c > b {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
        .map(|i| table[i].2)
}

/// `\d`.
pub(crate) fn digits() -> CharSet {
    CharSet::from_ranges(&[(0x30, 0x39)])
}

/// `\s`: WhiteSpace and LineTerminator.
pub(crate) fn spaces() -> CharSet {
    CharSet::from_ranges(&[
        (0x09, 0x0D),
        (0x20, 0x20),
        (0xA0, 0xA0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x2028, 0x2029),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
        (0xFEFF, 0xFEFF),
    ])
}

/// `WordCharacters`: with `u` and `i`, also the code points that fold into the basic set
/// (U+017F LONG S, U+212A KELVIN SIGN).
pub(crate) fn word_chars(unicode_ignore_case: bool) -> CharSet {
    let mut s = CharSet::from_ranges(&[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)]);
    if unicode_ignore_case {
        s.add(0x17F, 0x17F);
        s.add(0x212A, 0x212A);
        s.normalize();
    }
    s
}

/// LineTerminator.
pub(crate) fn is_line_terminator(c: u32) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// Strict name matching of `UnicodeMatchProperty` / `UnicodeMatchPropertyValue`: the
/// canonical names and the aliases in `PropertyAliases.txt` / `PropertyValueAliases.txt`,
/// case-sensitive, no loose matching.
pub(crate) fn property(name: &str, value: Option<&str>) -> Option<CharSet> {
    match value {
        None => {
            if let Some(m) = gc_mask(name) {
                return Some(gc_set(m));
            }
            binary(name)
        }
        Some(v) => match name {
            "General_Category" | "gc" => gc_mask(v).map(gc_set),
            "Script" | "sc" => script_index(v).map(|i| script_set(i, false)),
            "Script_Extensions" | "scx" => script_index(v).map(|i| script_set(i, true)),
            _ => None,
        },
    }
}

fn gc_mask(v: &str) -> Option<u32> {
    tables::GC_NAMES
        .iter()
        .find(|(s, l, a, _)| *s == v || *l == v || (!a.is_empty() && *a == v))
        .map(|e| e.3)
}

fn gc_set(mask: u32) -> CharSet {
    let mut s = CharSet::new();
    for &(a, b, v) in tables::GC_RANGES.iter() {
        if mask & (1 << v) != 0 {
            s.add(a, b);
        }
    }
    // `Cn`: everything not in a range.
    let cn = tables::GC.iter().position(|g| *g == "Cn").unwrap_or(2);
    if mask & (1 << cn) != 0 {
        let mut assigned = CharSet::new();
        for &(a, b, _) in tables::GC_RANGES.iter() {
            assigned.add(a, b);
        }
        assigned.normalize();
        s.add_set(&assigned.complement(MAX_CP));
    }
    s.normalize();
    s
}

fn script_index(v: &str) -> Option<u8> {
    tables::SC_NAMES
        .iter()
        .position(|(s, l, e)| *s == v || *l == v || e.contains(&v))
        .map(|i| i as u8)
}

fn script_set(sc: u8, extensions: bool) -> CharSet {
    let mut s = CharSet::new();
    let mut listed = CharSet::new();
    if extensions {
        for &(a, b, set) in tables::SCX_RANGES.iter() {
            listed.add(a, b);
            if tables::SCX_SETS
                .get(usize::from(set))
                .is_some_and(|x| x.contains(&sc))
            {
                s.add(a, b);
            }
        }
        listed.normalize();
    }
    let mut base = CharSet::new();
    if sc == tables::SC_UNKNOWN {
        let mut known = CharSet::new();
        for &(a, b, _) in tables::SC_RANGES.iter() {
            known.add(a, b);
        }
        known.normalize();
        base = known.complement(MAX_CP);
    } else {
        for &(a, b, v) in tables::SC_RANGES.iter() {
            if v == sc {
                base.add(a, b);
            }
        }
        base.normalize();
    }
    if extensions {
        // Script_Extensions = Script where ScriptExtensions.txt lists nothing.
        let unlisted = listed.complement(MAX_CP);
        for &(a, b) in base.ranges() {
            for &(c, d) in unlisted.ranges() {
                let lo = a.max(c);
                let hi = b.min(d);
                if lo <= hi {
                    s.add(lo, hi);
                }
            }
        }
    } else {
        s = base;
    }
    s.normalize();
    s
}

fn binary(name: &str) -> Option<CharSet> {
    match name {
        "Any" => return Some(CharSet::from_ranges(&[(0, MAX_CP)])),
        "ASCII" => return Some(CharSet::from_ranges(&[(0, 0x7F)])),
        "Assigned" => {
            let cn = tables::GC.iter().position(|g| *g == "Cn").unwrap_or(2);
            return Some(gc_set(!(1u32 << cn) & ((1 << 30) - 1)));
        }
        _ => {}
    }
    let (_, _, r) = tables::BINARY
        .iter()
        .find(|(l, other, _)| *l == name || other.contains(&name))?;
    Some(CharSet::from_ranges(r))
}

/// General_Category of `c` (for tests and diagnostics).
#[cfg(test)]
pub(crate) fn general_category(c: u32) -> &'static str {
    in_ranges(&tables::GC_RANGES, c).map_or("Cn", |v| tables::GC[usize::from(v)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets() {
        let mut s = CharSet::new();
        s.add(5, 9);
        s.add(1, 3);
        s.add(4, 4);
        s.normalize();
        assert_eq!(s.ranges(), &[(1, 9)]);
        assert_eq!(s.complement(20).ranges(), &[(0, 0), (10, 20)]);
        assert!(s.contains(9) && !s.contains(10));
        assert_eq!(general_category('A' as u32), "Lu");
        assert_eq!(general_category(0x378), "Cn");
        let l = property("Script", Some("Latin")).unwrap_or_default();
        assert!(l.contains('a' as u32) && !l.contains('1' as u32));
        assert!(property("L", None).is_some_and(|s| s.contains(0xE01)));
        assert!(property("Alphabetic", None).is_some());
        assert!(property("Alpha", None).is_some());
        assert!(property("alpha", None).is_none());
        let up = CharSet::from_ranges(&[(0x61, 0x7A)]).canonicalize(false);
        assert_eq!(up.ranges(), &[(0x41, 0x5A)]);
        assert_eq!(canonicalize(0x212A, true), 'k' as u32);
    }
}
