//! Unicode Normalization Form C (UAX #15) and the character properties it needs.
//!
//! Canonical decompositions are stored fully expanded; Hangul syllables are
//! decomposed and composed arithmetically. Canonical ordering sorts each run of
//! non-starters with a stable sort, so adversarial input stays O(n log n).

use super::range_value;
use super::tables::{
    CHAR_PROPS, COMP_KEYS, COMP_SECOND, COMP_VALUES, DECOMP_BLOB, DECOMP_CPS, DECOMP_VALUES,
};

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

/// Below this code point every character is a starter with `NFC_QC=Yes` and no
/// canonical decomposition starts before U+00C0.
const FIRST_NON_TRIVIAL: u32 = 0x300;

/// Packed [`CHAR_PROPS`] value of `c`.
fn props(c: char) -> u32 {
    range_value(&CHAR_PROPS, 11, c as u32)
}

/// Canonical_Combining_Class of `c`.
pub(super) fn ccc(c: char) -> u8 {
    (props(c) & 0xFF) as u8
}

/// Whether `c` has General_Category Mark (Mn, Mc or Me).
pub(super) fn is_mark(c: char) -> bool {
    props(c) & 0x400 != 0
}

/// NFC quick check: `true` when the text is certainly in NFC (every code point
/// has `NFC_QC=Yes` and combining marks are in canonical order). `false` means
/// "no or maybe": normalize to find out.
pub(super) fn quick_check(chars: impl Iterator<Item = char>) -> bool {
    let mut last = 0u8;
    for c in chars {
        if (c as u32) < FIRST_NON_TRIVIAL {
            last = 0;
            continue;
        }
        let p = props(c);
        let cc = (p & 0xFF) as u8;
        if (cc != 0 && last > cc) || (p >> 8) & 3 != 0 {
            return false;
        }
        last = cc;
    }
    true
}

/// Append the full canonical decomposition of `c` with combining classes.
fn decompose(c: char, out: &mut Vec<(char, u8)>) {
    let cp = c as u32;
    if cp < 0xC0 {
        out.push((c, 0));
        return;
    }
    if let Some(s) = cp.checked_sub(S_BASE).filter(|&s| s < S_COUNT) {
        let jamo = [
            L_BASE + s / N_COUNT,
            V_BASE + (s % N_COUNT) / T_COUNT,
            T_BASE + s % T_COUNT,
        ];
        for (i, j) in jamo.into_iter().enumerate() {
            if i < 2 || j != T_BASE {
                if let Some(j) = char::from_u32(j) {
                    out.push((j, 0));
                }
            }
        }
        return;
    }
    if let Ok(i) = DECOMP_CPS.binary_search(&cp) {
        let expanded = DECOMP_VALUES.get(i).and_then(|&v| {
            let offset = (v >> 8) as usize;
            DECOMP_BLOB.get(offset..offset + (v & 0xFF) as usize)
        });
        if let Some(s) = expanded {
            out.extend(s.chars().map(|d| (d, ccc(d))));
            return;
        }
    }
    out.push((c, ccc(c)));
}

/// Canonical ordering: stable sort of every run of non-starters by class.
fn reorder(buf: &mut [(char, u8)]) {
    let mut i = 0;
    while i < buf.len() {
        let start = i;
        while buf.get(i).is_some_and(|&(_, cc)| cc != 0) {
            i += 1;
        }
        if i - start > 1 {
            if let Some(run) = buf.get_mut(start..i) {
                run.sort_by_key(|&(_, cc)| cc);
            }
        }
        i += 1;
    }
}

/// The primary composite of `a` followed by `b`, if any.
fn compose_pair(a: char, b: char) -> Option<char> {
    let (a, b) = (a as u32, b as u32);
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE) % T_COUNT == 0
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + (b - T_BASE));
    }
    let second = u32::try_from(COMP_SECOND.binary_search(&b).ok()?).ok()?;
    let i = COMP_KEYS.binary_search(&((second << 21) | a)).ok()?;
    COMP_VALUES.get(i).and_then(|&c| char::from_u32(c))
}

/// Normalize to NFC.
pub(super) fn nfc(chars: impl Iterator<Item = char>) -> Vec<char> {
    let mut buf = Vec::new();
    for c in chars {
        decompose(c, &mut buf);
    }
    reorder(&mut buf);

    // Canonical composition.
    let mut out: Vec<char> = Vec::with_capacity(buf.len());
    let mut starter: Option<usize> = None;
    // Class of the last character after the starter; `None` when adjacent.
    let mut last_ccc: Option<u8> = None;
    for (c, cc) in buf {
        if let Some(slot) = starter.and_then(|s| out.get_mut(s)) {
            let unblocked = match last_ccc {
                None => true,
                Some(last) => last != 0 && last < cc,
            };
            if unblocked {
                if let Some(composite) = compose_pair(*slot, c) {
                    *slot = composite;
                    continue;
                }
            }
        }
        if cc == 0 {
            starter = Some(out.len());
            last_ccc = None;
        } else {
            last_ccc = Some(cc);
        }
        out.push(c);
    }
    out
}

/// Whether `chars` is in NFC.
pub(super) fn is_nfc(chars: &[char]) -> bool {
    quick_check(chars.iter().copied()) || nfc(chars.iter().copied()) == chars
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn n(s: &str) -> String {
        nfc(s.chars()).into_iter().collect()
    }

    #[test]
    fn basics() {
        assert_eq!(n("a\u{300}"), "\u{e0}");
        assert_eq!(n("\u{e0}\u{308}"), "\u{e0}\u{308}");
        // Reordering: horn (216) sorts before dot below (220), then both compose.
        assert_eq!(n("o\u{323}\u{31b}"), "\u{1ee3}");
        assert_eq!(n("\u{1100}\u{1161}\u{11a8}"), "\u{ac01}");
        assert_eq!(n("\u{ac00}\u{11a8}"), "\u{ac01}");
        // Singletons and exclusions do not recompose.
        assert_eq!(n("\u{212b}"), "\u{c5}");
        assert_eq!(n("\u{958}"), "\u{915}\u{93c}");
        // Thai: Sara U (103) sorts before Mai Ek (107); Sara Am does not decompose.
        assert_eq!(n("\u{e01}\u{e48}\u{e38}"), "\u{e01}\u{e38}\u{e48}");
        assert_eq!(n("\u{e33}"), "\u{e33}");
        assert!(quick_check("abc\u{e01}\u{e38}\u{e48}".chars()));
        assert!(!quick_check("\u{e01}\u{e48}\u{e38}".chars()));
        assert!(!quick_check("a\u{300}".chars()));
        assert!(!is_nfc(&['a', '\u{308}', '\u{300}']));
        assert!(is_nfc(&['\u{e4}', '\u{300}']));
    }

    #[test]
    fn trivial_prefix() {
        for cp in 0..FIRST_NON_TRIVIAL {
            let c = char::from_u32(cp).unwrap_or('\0');
            assert_eq!(props(c) & 0x3FF, 0, "U+{cp:04X}");
        }
        assert!(DECOMP_CPS.iter().all(|&cp| cp >= 0xC0));
    }

    #[test]
    fn long_runs_of_marks() {
        let input: String = std::iter::repeat_n("\u{301}\u{316}", 50_000).collect();
        let out = nfc(input.chars());
        assert_eq!(out.len(), 100_000);
        // Stable sort by class: every U+0316 (220) before every U+0301 (230).
        assert!(out[..50_000].iter().all(|&c| c == '\u{316}'));
        assert!(out[50_000..].iter().all(|&c| c == '\u{301}'));
    }

    fn parse_field(field: &str) -> Option<Vec<char>> {
        field
            .split_whitespace()
            .map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32))
            .collect()
    }

    /// Runs NormalizationTest.txt (or a sample of it): the NFC columns of every
    /// line, and with `full`, that every code point not listed in Part 1 is its
    /// own NFC. Returns the number of lines checked.
    fn run_normalization_test(text: &str, full: bool) -> usize {
        let mut part = "";
        let mut part1 = BTreeSet::new();
        let mut lines = 0;
        let mut failures = Vec::new();
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            if line.starts_with("@Part") {
                part = line.split_whitespace().next().unwrap_or("");
                continue;
            }
            let fields: Vec<Option<Vec<char>>> = line.split(';').take(5).map(parse_field).collect();
            let [Some(c1), Some(c2), Some(c3), Some(c4), Some(c5)] = &fields[..] else {
                panic!("bad line: {line}");
            };
            if part == "@Part1" {
                if let [c] = c1[..] {
                    part1.insert(c);
                }
            }
            let checks = [(c1, c2), (c2, c2), (c3, c2), (c4, c4), (c5, c4)];
            for (input, expected) in checks {
                let actual = nfc(input.iter().copied());
                if &actual != expected {
                    failures.push(format!("{line}: NFC({input:?}) = {actual:?}"));
                }
                if quick_check(input.iter().copied()) && actual != *input {
                    failures.push(format!("{line}: quick check passed {input:?}"));
                }
            }
            lines += 1;
        }
        let mut code_points = 0;
        if full {
            for c in (0..=0x10_FFFFu32).filter_map(char::from_u32) {
                if !part1.contains(&c) {
                    code_points += 1;
                    if nfc(std::iter::once(c)) != [c] {
                        failures.push(format!("U+{:04X} is not its own NFC", c as u32));
                    }
                }
            }
        }
        println!(
            "NormalizationTest: {lines} lines, {code_points} unlisted code points, {} failures",
            failures.len()
        );
        for f in failures.iter().take(50) {
            println!("  FAILED {f}");
        }
        assert!(failures.is_empty(), "{} NFC failures", failures.len());
        lines
    }

    #[test]
    fn normalization_test_sample() {
        let text = include_str!("../../tests/data/NormalizationTest-sample.txt");
        assert!(run_normalization_test(text, false) > 1000);
    }

    /// The whole NormalizationTest.txt; run by `cargo xtask verify-unicode`.
    #[test]
    #[ignore = "needs the Unicode data cache; run `cargo xtask verify-unicode`"]
    fn normalization_test_full() {
        let path = std::env::var("RESINCORE_NORMALIZATION_TEST").unwrap_or_else(|_| {
            panic!("set RESINCORE_NORMALIZATION_TEST (cargo xtask verify-unicode)")
        });
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert!(run_normalization_test(&text, true) > 15_000);
    }
}
