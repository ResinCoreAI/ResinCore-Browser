//! A reduced "domain to ASCII" (UTS #46 ToASCII) implementation.
//!
//! The URL Standard calls UTS #46 with `CheckHyphens=false`,
//! `CheckBidi=true`, `CheckJoiners=true`, `UseSTD3ASCIIRules=false`,
//! `Transitional_Processing=false` and `VerifyDnsLength=false`.
//!
//! This module does **not** ship the UTS #46 mapping table or Unicode
//! normalization data. Instead it applies:
//!
//! * ASCII lowercasing, and Unicode lowercasing (`char::to_lowercase`) for
//!   other cased letters, which covers the case-mapping part of the table;
//! * full-width ASCII forms (U+FF01..U+FF5E) and the Latin letters and
//!   digits of the Mathematical Alphanumeric Symbols block mapped to ASCII,
//!   and the ideographic / full-width full stops mapped to `.`;
//! * a small set of default-ignorable code points that UTS #46 removes
//!   (soft hyphen, zero width space, variation selectors, BOM, ...);
//! * space-like code points mapped to U+0020 (which the URL parser then
//!   rejects as a forbidden domain code point);
//! * a small disallowed set (C1 controls, U+FFFD, noncharacters, private use,
//!   bidi/line-separator format characters, tag characters, ideographic
//!   description characters);
//! * Punycode encoding of non-ASCII labels and validation of `xn--` labels;
//! * the CONTEXTJ rule for ZWJ/ZWNJ approximated as "must follow a virama",
//!   with ZWNJ also allowed between two Arabic-script letters (an
//!   approximation of the joining-type branch).
//!
//! Not implemented: NFC normalization, other compatibility mappings (e.g.
//! `ﬁ` → `fi`, circled digits, superscripts, `⩴` → `::=`), the Bidi rule
//! (`CheckBidi`), exact joining types, and detection of unassigned code
//! points.

use crate::punycode;

/// Map one code point per (approximate) UTS #46 rules, appending the result to
/// `out`. Returns `Err` for disallowed code points.
fn map_char(c: char, out: &mut String) -> Result<(), ()> {
    let cp = c as u32;
    match cp {
        0x41..=0x5A => out.push(c.to_ascii_lowercase()),
        0x00..=0x7F => out.push(c),
        // Ignored (mapped to nothing).
        0xAD
        | 0x34F
        | 0x180B..=0x180F
        | 0x200B
        | 0x2060
        | 0x2064
        | 0x206A..=0x206F
        | 0xFE00..=0xFE0F
        | 0xFEFF
        | 0x1BCA0..=0x1BCA3
        | 0xE0100..=0xE01EF => {}
        // Full-width ASCII.
        0xFF01..=0xFF5E => {
            let mapped = char::from_u32(cp - 0xFEE0).ok_or(())?;
            out.push(mapped.to_ascii_lowercase());
        }
        // Mathematical alphanumeric Latin letters (13 alphabets of A-Z a-z),
        // excluding the unassigned holes, and digits (5 sets of 0-9).
        0x1D400..=0x1D6A3 if !is_math_hole(cp) => {
            let index = (cp - 0x1D400) % 52;
            out.push(char::from(b'a' + (index % 26) as u8));
        }
        0x1D400..=0x1D6A3 => return Err(()),
        0x1D7CE..=0x1D7FF => out.push(char::from(b'0' + ((cp - 0x1D7CE) % 10) as u8)),
        // Ideographic and half-width full stops.
        0x3002 | 0xFF61 => out.push('.'),
        // Space-like code points map to U+0020.
        0xA0 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 => out.push(' '),
        _ if is_disallowed(cp) => return Err(()),
        _ => out.extend(c.to_lowercase()),
    }
    Ok(())
}

/// Unassigned code points inside the mathematical Latin letter range (their
/// letters live in the Letterlike Symbols block instead).
fn is_math_hole(cp: u32) -> bool {
    matches!(
        cp,
        0x1D455
            | 0x1D49D
            | 0x1D4A0
            | 0x1D4A1
            | 0x1D4A3
            | 0x1D4A4
            | 0x1D4A7
            | 0x1D4A8
            | 0x1D4AD
            | 0x1D4BA
            | 0x1D4BC
            | 0x1D4C4
            | 0x1D506
            | 0x1D50B
            | 0x1D50C
            | 0x1D515
            | 0x1D51D
            | 0x1D53A
            | 0x1D53F
            | 0x1D545
            | 0x1D547
            | 0x1D548
            | 0x1D549
            | 0x1D551
    )
}

/// Arabic-script letters (an approximation of the dual/left/right-joining
/// letters used by the CONTEXTJ rule for ZWNJ).
fn is_arabic_letter(cp: u32) -> bool {
    matches!(cp,
        0x620..=0x64A | 0x66E..=0x6D3 | 0x6D5 | 0x6EE..=0x6FF | 0x750..=0x77F | 0x8A0..=0x8C9
    )
}

fn is_disallowed(cp: u32) -> bool {
    matches!(cp,
        0x80..=0x9F
        | 0x6DD
        | 0x200E | 0x200F | 0x2028..=0x202E | 0x2066..=0x2069
        | 0x2FF0..=0x2FFF
        | 0xE0000..=0xE00FF
        | 0xFFF9..=0xFFFD
        | 0xFDD0..=0xFDEF
        | 0xE000..=0xF8FF
        | 0xF0000..=0x10FFFF
    ) || (cp & 0xFFFE) == 0xFFFE
}

fn is_combining_mark(cp: u32) -> bool {
    matches!(cp,
        0x300..=0x36F
        | 0x483..=0x489
        | 0x591..=0x5BD
        | 0x610..=0x61A
        | 0x64B..=0x65F
        | 0x900..=0x903
        | 0x93A..=0x94F
        | 0xE31 | 0xE34..=0xE3A | 0xE47..=0xE4E
        | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF
        | 0x20D0..=0x20FF
        | 0xFE20..=0xFE2F
    )
}

fn is_virama(cp: u32) -> bool {
    matches!(
        cp,
        0x94D
            | 0x9CD
            | 0xA4D
            | 0xACD
            | 0xB4D
            | 0xBCD
            | 0xC4D
            | 0xCCD
            | 0xD3B
            | 0xD3C
            | 0xD4D
            | 0xDCA
            | 0xE3A
            | 0xEBA
            | 0xF84
            | 0x1039
            | 0x103A
            | 0x1714
            | 0x1715
            | 0x1734
            | 0x17D2
            | 0x1A60
            | 0x1B44
            | 0x1BAA
            | 0x1BAB
            | 0x1BF2
            | 0x1BF3
            | 0x2D7F
            | 0xA806
            | 0xA82C
            | 0xA8C4
            | 0xA953
            | 0xA9C0
            | 0xAAF6
            | 0xABED
            | 0x10A3F
            | 0x11046
            | 0x11070
            | 0x1107F
            | 0x110B9
            | 0x11133
            | 0x11134
            | 0x111C0
            | 0x11235
            | 0x112EA
            | 0x1134D
            | 0x11442
            | 0x114C2
            | 0x115BF
            | 0x1163F
            | 0x116B6
            | 0x1172B
            | 0x11839
            | 0x1193D
            | 0x1193E
            | 0x119E0
            | 0x11A34
            | 0x11A47
            | 0x11A99
            | 0x11C3F
            | 0x11D44
            | 0x11D45
            | 0x11D97
    )
}

/// Validity criteria (UTS #46 section 4.1), reduced as documented above.
fn validate_label(label: &[char]) -> Result<(), ()> {
    let Some(&first) = label.first() else {
        return Ok(());
    };
    if is_combining_mark(first as u32) {
        return Err(());
    }
    if label.len() >= 4 && label[..4].iter().collect::<String>() == "xn--" {
        return Err(());
    }
    let mut scratch = String::new();
    for (i, &c) in label.iter().enumerate() {
        // The label must already be in mapped form.
        scratch.clear();
        map_char(c, &mut scratch)?;
        let mut mapped = scratch.chars();
        if mapped.next() != Some(c) || mapped.next().is_some() {
            return Err(());
        }
        if c == '.' {
            return Err(());
        }
        if matches!(c, '\u{200C}' | '\u{200D}') {
            let prev = i.checked_sub(1).map(|p| label[p] as u32);
            let next = label.get(i + 1).map(|&n| n as u32);
            let prev_is_virama = prev.is_some_and(is_virama);
            // CONTEXTJ for ZWNJ also allows it between joining letters; this
            // is approximated as "between two Arabic-script letters".
            let between_arabic_letters = c == '\u{200C}'
                && prev.is_some_and(is_arabic_letter)
                && next.is_some_and(is_arabic_letter);
            if !prev_is_virama && !between_arabic_letters {
                return Err(());
            }
        }
    }
    Ok(())
}

/// Whether `label` starts with an ASCII case-insensitive `xn--`.
fn starts_with_xn(label: &str) -> bool {
    label.len() >= 4 && label.as_bytes()[..4].eq_ignore_ascii_case(b"xn--")
}

/// Domain to ASCII with `beStrict = false`. Returns `Err` on failure,
/// including when the result is the empty string.
pub(crate) fn domain_to_ascii(domain: &str) -> Result<String, ()> {
    // The URL Standard's domain parser: when not strict and the domain is
    // ASCII, the result is the ASCII-lowercased domain regardless of the
    // outcome of UTS #46 processing (web compatibility). This also means
    // invalid `xn--` labels in an all-ASCII domain are accepted.
    if domain.is_ascii() {
        if domain.is_empty() {
            return Err(());
        }
        return Ok(domain.to_ascii_lowercase());
    }

    let mut mapped = String::with_capacity(domain.len());
    for c in domain.chars() {
        map_char(c, &mut mapped)?;
    }

    let mut out = String::with_capacity(mapped.len());
    for (i, label) in mapped.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        if starts_with_xn(label) {
            if !label.is_ascii() {
                return Err(());
            }
            let decoded = punycode::decode(&label[4..]).ok_or(())?;
            // An empty or all-ASCII decoding (`xn--`, `xn--abc-`) is accepted,
            // matching the URL Standard's tests.
            validate_label(&decoded)?;
            out.push_str(label);
        } else if label.is_ascii() {
            out.push_str(label);
        } else {
            let chars: Vec<char> = label.chars().collect();
            validate_label(&chars)?;
            out.push_str("xn--");
            out.push_str(&punycode::encode(&chars).ok_or(())?);
        }
    }
    if out.is_empty() {
        return Err(());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_fast_path() {
        assert_eq!(domain_to_ascii("ExAmPle.COM").unwrap(), "example.com");
        assert!(domain_to_ascii("").is_err());
    }

    #[test]
    fn thai_and_umlaut() {
        assert_eq!(
            domain_to_ascii("\u{e44}\u{e17}\u{e22}.com").unwrap(),
            "xn--o3cw4h.com"
        );
        assert_eq!(
            domain_to_ascii("B\u{dc}CHER.de").unwrap(),
            "xn--bcher-kva.de"
        );
        assert_eq!(domain_to_ascii("xn--o3cw4h.com").unwrap(), "xn--o3cw4h.com");
        assert_eq!(domain_to_ascii("XN--O3CW4H.com").unwrap(), "xn--o3cw4h.com");
    }

    #[test]
    fn fullwidth_and_ignored() {
        assert_eq!(domain_to_ascii("\u{ff27}\u{ff4f}.com").unwrap(), "go.com");
        assert_eq!(domain_to_ascii("a\u{ad}b\u{3002}c").unwrap(), "ab.c");
        // Mathematical bold "LOCAL" and bold digit one.
        let bold = "\u{1d40b}\u{1d40e}\u{1d402}\u{1d400}\u{1d40b}\u{1d7cf}";
        assert_eq!(domain_to_ascii(bold).unwrap(), "local1");
        assert!(domain_to_ascii("\u{1d455}").is_err());
    }

    #[test]
    fn invalid_xn_labels() {
        assert_eq!(domain_to_ascii("xn--").unwrap(), "xn--");
        // All-ASCII domains are only lowercased, even with invalid Punycode.
        assert_eq!(domain_to_ascii("xn--a.com").unwrap(), "xn--a.com");
        assert_eq!(domain_to_ascii("XN--LS8H=").unwrap(), "xn--ls8h=");
        // With a non-ASCII label present, `xn--` labels are validated.
        assert!(domain_to_ascii("xn--a.\u{df}").is_err());
        assert_eq!(
            domain_to_ascii("xn--zca.\u{df}").unwrap(),
            "xn--zca.xn--zca"
        );
        assert!(domain_to_ascii("xn--ls8h\u{e9}").is_err());
    }

    #[test]
    fn disallowed() {
        assert!(domain_to_ascii("a\u{fffd}b").is_err());
        assert!(domain_to_ascii("a\u{200d}b").is_err());
        assert!(domain_to_ascii("\u{301}a").is_err());
    }
}
