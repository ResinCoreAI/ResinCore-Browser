//! Generator `unicode-js` (phase-4 design WP-B2): the Unicode tables of the JS RegExp engine
//! in `resincore-script`.
//!
//! Inputs (Unicode 18.0.0, locked in `xtask/data-sources.lock`, fetched by
//! `cargo xtask fetch-data`): `UnicodeData.txt`, `CaseFolding.txt`, `SpecialCasing.txt`,
//! `Scripts.txt`, `ScriptExtensions.txt`, `PropList.txt`, `DerivedCoreProperties.txt`,
//! `DerivedNormalizationProps.txt`, `extracted/DerivedBinaryProperties.txt`,
//! `emoji/emoji-data.txt`, `PropertyAliases.txt`, `PropertyValueAliases.txt`.
//!
//! Output `crates/resincore-script/src/regexp/tables.rs`:
//!
//! - `CANON_UNICODE`: simple case folding (status C and S), `Canonicalize` with the `u` flag.
//! - `CANON_LEGACY`: `Canonicalize` without `u`: the full uppercase mapping of a code unit
//!   when it is one code unit long, and not a non-ASCII unit mapping into ASCII.
//! - General_Category, Script and Script_Extensions as sorted ranges with value names and
//!   aliases, and the binary properties of ECMA-262 table "Binary Unicode property aliases"
//!   (except `Any`, `ASCII` and `Assigned`, which the engine computes).
//!
//! Without the cache, `--check` verifies the `source:` hashes recorded in the committed file
//! against the lock and reports SKIPPED.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{Generated, Output, header};
use crate::Result;
use crate::data;

const UCD: &str = "unicode-18.0.0/ucd/";
const INPUTS: [&str; 12] = [
    "UnicodeData.txt",
    "CaseFolding.txt",
    "SpecialCasing.txt",
    "Scripts.txt",
    "ScriptExtensions.txt",
    "PropList.txt",
    "DerivedCoreProperties.txt",
    "DerivedNormalizationProps.txt",
    "extracted/DerivedBinaryProperties.txt",
    "emoji/emoji-data.txt",
    "PropertyAliases.txt",
    "PropertyValueAliases.txt",
];
const OUT: &str = "crates/resincore-script/src/regexp/tables.rs";
const N: usize = 0x11_0000;
/// Size budget of the emitted static data, in bytes.
const BUDGET: usize = 320 * 1024;

/// ECMA-262 binary properties that come from the UCD files (long names).
const BINARY: [&str; 50] = [
    "ASCII_Hex_Digit",
    "Alphabetic",
    "Bidi_Control",
    "Bidi_Mirrored",
    "Case_Ignorable",
    "Cased",
    "Changes_When_Casefolded",
    "Changes_When_Casemapped",
    "Changes_When_Lowercased",
    "Changes_When_NFKC_Casefolded",
    "Changes_When_Titlecased",
    "Changes_When_Uppercased",
    "Dash",
    "Default_Ignorable_Code_Point",
    "Deprecated",
    "Diacritic",
    "Emoji",
    "Emoji_Component",
    "Emoji_Modifier",
    "Emoji_Modifier_Base",
    "Emoji_Presentation",
    "Extended_Pictographic",
    "Extender",
    "Grapheme_Base",
    "Grapheme_Extend",
    "Hex_Digit",
    "IDS_Binary_Operator",
    "IDS_Trinary_Operator",
    "ID_Continue",
    "ID_Start",
    "Ideographic",
    "Join_Control",
    "Logical_Order_Exception",
    "Lowercase",
    "Math",
    "Noncharacter_Code_Point",
    "Pattern_Syntax",
    "Pattern_White_Space",
    "Quotation_Mark",
    "Radical",
    "Regional_Indicator",
    "Sentence_Terminal",
    "Soft_Dotted",
    "Terminal_Punctuation",
    "Unified_Ideograph",
    "Uppercase",
    "Variation_Selector",
    "White_Space",
    "XID_Continue",
    "XID_Start",
];

/// The 30 General_Category values; a range's value is an index here.
const GC: [&str; 30] = [
    "Cc", "Cf", "Cn", "Co", "Cs", "Ll", "Lm", "Lo", "Lt", "Lu", "Mc", "Me", "Mn", "Nd", "Nl", "No",
    "Pc", "Pd", "Pe", "Pf", "Pi", "Po", "Ps", "Sc", "Sk", "Sm", "So", "Zl", "Zp", "Zs",
];

pub fn generate(root: &Path) -> Result<Generated> {
    let mut inputs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for f in INPUTS {
        let name = format!("{UCD}{f}");
        match data::read_cached(root, &name)? {
            Some(bytes) => {
                inputs.insert(name, bytes);
            }
            None => return offline_check(root),
        }
    }
    let text = |f: &str| -> Result<&str> {
        let name = format!("{UCD}{f}");
        std::str::from_utf8(&inputs[&name]).map_err(|e| format!("{name}: {e}"))
    };

    // General_Category and the simple uppercase mapping.
    let mut gc = vec![2u8; N]; // Cn
    let mut upper: HashMap<u32, u32> = HashMap::new();
    let mut first: Option<u32> = None;
    for line in text("UnicodeData.txt")?.lines() {
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 15 {
            continue;
        }
        let cp = hex(f[0])?;
        let cat = GC
            .iter()
            .position(|g| *g == f[2])
            .ok_or_else(|| format!("unknown category {}", f[2]))? as u8;
        if f[1].ends_with(", First>") {
            first = Some(cp);
            continue;
        }
        let lo = if f[1].ends_with(", Last>") {
            first.take().ok_or("Last without First")?
        } else {
            cp
        };
        for c in lo..=cp {
            gc[c as usize] = cat;
        }
        if !f[12].is_empty() {
            upper.insert(cp, hex(f[12])?);
        }
    }
    // Full uppercase mappings longer than one code point (unconditional lines only).
    let mut multi_upper: Vec<u32> = Vec::new();
    for line in data_lines(text("SpecialCasing.txt")?) {
        let f: Vec<&str> = line.split(';').map(str::trim).collect();
        if f.len() < 5 || !f[4].is_empty() {
            continue;
        }
        let cp = hex(f[0])?;
        let up: Vec<&str> = f[3].split_whitespace().collect();
        if up.len() != 1 {
            multi_upper.push(cp);
        } else {
            upper.insert(cp, hex(up[0])?);
        }
    }
    let mut canon_legacy: Vec<(u32, u32)> = Vec::new();
    for cu in 0u32..=0xFFFF {
        if multi_upper.contains(&cu) {
            continue;
        }
        if let Some(&u) = upper.get(&cu)
            && u != cu
            && u <= 0xFFFF
            && !(cu >= 128 && u < 128)
        {
            canon_legacy.push((cu, u));
        }
    }

    // Simple case folding.
    let mut canon_unicode: Vec<(u32, u32)> = Vec::new();
    for line in data_lines(text("CaseFolding.txt")?) {
        let f: Vec<&str> = line.split(';').map(str::trim).collect();
        if f.len() < 3 || !(f[1] == "C" || f[1] == "S") {
            continue;
        }
        canon_unicode.push((hex(f[0])?, hex(f[2])?));
    }
    canon_unicode.sort_unstable();

    // Property and value aliases.
    // Long name → the other names (short name first, then extra aliases).
    let mut prop_aliases: HashMap<String, Vec<String>> = HashMap::new();
    for line in data_lines(text("PropertyAliases.txt")?) {
        let f: Vec<&str> = line.split(';').map(str::trim).collect();
        if f.len() >= 2 {
            let mut names = vec![f[0].to_string()];
            names.extend(f[2..].iter().map(|s| s.to_string()));
            prop_aliases.insert(f[1].to_string(), names);
        }
    }
    let mut gc_names: Vec<(String, String, String, u32)> = Vec::new();
    // (short, long, extra aliases)
    let mut sc_names: Vec<(String, String, Vec<String>)> = Vec::new();
    for line in text("PropertyValueAliases.txt")?.lines() {
        let (body, comment) = line.split_once('#').unwrap_or((line, ""));
        let f: Vec<&str> = body.split(';').map(str::trim).collect();
        if f.len() < 3 {
            continue;
        }
        match f[0] {
            "gc" => {
                let mask = if let Some(i) = GC.iter().position(|g| *g == f[1]) {
                    1u32 << i
                } else {
                    let mut m = 0;
                    for member in comment.split('|').map(str::trim) {
                        let i = GC
                            .iter()
                            .position(|g| *g == member)
                            .ok_or_else(|| format!("gc group {}: member {member}", f[1]))?;
                        m |= 1 << i;
                    }
                    m
                };
                let alias = f.get(3).copied().unwrap_or("").to_string();
                gc_names.push((f[1].into(), f[2].into(), alias, mask));
            }
            "sc" => {
                let extra = f[3..].iter().map(|s| s.to_string()).collect();
                sc_names.push((f[1].into(), f[2].into(), extra));
            }
            _ => {}
        }
    }
    if gc_names.len() != 38 {
        return Err(format!("expected 38 gc values, found {}", gc_names.len()));
    }
    let sc_index = |name: &str| -> Result<u8> {
        sc_names
            .iter()
            .position(|(s, l, _)| s == name || l == name)
            .map(|i| i as u8)
            .ok_or_else(|| format!("unknown script {name}"))
    };
    let unknown = sc_index("Zzzz")?;

    // Script and Script_Extensions.
    let mut sc = vec![unknown; N];
    for line in data_lines(text("Scripts.txt")?) {
        let (r, v) = line.split_once(';').ok_or("Scripts.txt: no ';'")?;
        let (a, b) = range(r)?;
        let s = sc_index(v.trim())?;
        for c in a..=b {
            sc[c as usize] = s;
        }
    }
    let mut scx_sets: Vec<Vec<u8>> = Vec::new();
    let mut scx = vec![u16::MAX; N];
    for line in data_lines(text("ScriptExtensions.txt")?) {
        let (r, v) = line.split_once(';').ok_or("ScriptExtensions.txt: no ';'")?;
        let (a, b) = range(r)?;
        let mut set = v
            .split_whitespace()
            .map(sc_index)
            .collect::<Result<Vec<u8>>>()?;
        set.sort_unstable();
        let idx = match scx_sets.iter().position(|s| *s == set) {
            Some(i) => i,
            None => {
                scx_sets.push(set);
                scx_sets.len() - 1
            }
        };
        for c in a..=b {
            scx[c as usize] = idx as u16;
        }
    }

    // Binary properties.
    let mut bins: BTreeMap<&str, Vec<bool>> = BINARY.iter().map(|b| (*b, vec![false; N])).collect();
    for f in [
        "PropList.txt",
        "DerivedCoreProperties.txt",
        "DerivedNormalizationProps.txt",
        "extracted/DerivedBinaryProperties.txt",
        "emoji/emoji-data.txt",
    ] {
        for line in data_lines(text(f)?) {
            let parts: Vec<&str> = line.split(';').map(str::trim).collect();
            if parts.len() != 2 {
                continue;
            }
            if let Some(bits) = bins.get_mut(parts[1]) {
                let (a, b) = range(parts[0])?;
                for c in a..=b {
                    bits[c as usize] = true;
                }
            }
        }
    }
    for (name, bits) in &bins {
        if !bits.iter().any(|&b| b) {
            return Err(format!("binary property {name} is empty"));
        }
    }

    // Spot checks against well-known values.
    let canon = |c: u32| {
        canon_legacy
            .binary_search_by_key(&c, |p| p.0)
            .map_or(c, |i| canon_legacy[i].1)
    };
    let fold = |c: u32| {
        canon_unicode
            .binary_search_by_key(&c, |p| p.0)
            .map_or(c, |i| canon_unicode[i].1)
    };
    let checks = [
        (canon('a' as u32), 'A' as u32),
        (canon(0xDF), 0xDF),   // ß uppercases to "SS"
        (canon(0x17F), 0x17F), // ſ → S would cross into ASCII
        (canon(0x3C2), 0x3A3), // ς → Σ
        (fold('A' as u32), 'a' as u32),
        (fold(0x212A), 'k' as u32), // KELVIN SIGN
        (fold(0x1E9E), 0xDF),
        (u32::from(gc['A' as usize]), 9),
        (u32::from(sc[0x0E01]), u32::from(sc_index("Thai")?)),
    ];
    for (i, (got, want)) in checks.iter().enumerate() {
        if got != want {
            return Err(format!(
                "unicode-js spot check {i}: got {got:#x}, want {want:#x}"
            ));
        }
    }

    // Emit.
    let sources: Vec<(String, &[u8])> = INPUTS
        .iter()
        .map(|f| {
            let n = format!("{UCD}{f}");
            let b = inputs[&n].as_slice();
            (n, b)
        })
        .collect();
    let refs: Vec<(&str, &[u8])> = sources.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    let mut o = header("unicode-js", &refs);
    let mut size = 0usize;
    o.push_str(
        "//! Unicode 18.0.0 tables of the RegExp engine (see `xtask/src/gen/unicode_js.rs`).\n",
    );
    o.push_str("//! Unicode License v3 (https://www.unicode.org/license.txt).\n\n");
    o.push_str("#![allow(clippy::unreadable_literal)]\n\n");

    let _ = writeln!(
        o,
        "/// Simple case folding (`Canonicalize` with the `u` flag), sorted by source.\npub(crate) static CANON_UNICODE: [(u32, u32); {}] = [",
        canon_unicode.len()
    );
    for (a, b) in &canon_unicode {
        let _ = writeln!(o, "    (0x{a:04X}, 0x{b:04X}),");
    }
    o.push_str("];\n\n");
    size += canon_unicode.len() * 8;

    let _ = writeln!(
        o,
        "/// `Canonicalize` without the `u` flag (code units), sorted by source.\npub(crate) static CANON_LEGACY: [(u16, u16); {}] = [",
        canon_legacy.len()
    );
    for (a, b) in &canon_legacy {
        let _ = writeln!(o, "    (0x{a:04X}, 0x{b:04X}),");
    }
    o.push_str("];\n\n");
    size += canon_legacy.len() * 4;

    // General_Category ranges (Cn omitted).
    let gc_ranges = runs(&gc, |&v| v != 2);
    o.push_str("/// The General_Category values; range values index this.\n");
    let _ = writeln!(o, "pub(crate) static GC: [&str; 30] = {GC:?};\n");
    let _ = writeln!(
        o,
        "/// General_Category ranges (`start`, `end`, value); code points outside are `Cn`.\npub(crate) static GC_RANGES: [(u32, u32, u8); {}] = [",
        gc_ranges.len()
    );
    for (a, b, v) in &gc_ranges {
        let _ = writeln!(o, "    (0x{a:04X}, 0x{b:04X}, {v}),");
    }
    o.push_str("];\n\n");
    size += gc_ranges.len() * 12;
    let _ = writeln!(
        o,
        "/// General_Category value names: (short, long, other alias or \"\", mask of `GC` bits).\npub(crate) static GC_NAMES: [(&str, &str, &str, u32); {}] = [",
        gc_names.len()
    );
    for (s, l, a, m) in &gc_names {
        let _ = writeln!(o, "    ({s:?}, {l:?}, {a:?}, 0x{m:08X}),");
    }
    o.push_str("];\n\n");

    // Scripts.
    let _ = writeln!(
        o,
        "/// Script names: (short, long, other aliases); range values index this.\npub(crate) static SC_NAMES: [(&str, &str, &[&str]); {}] = [",
        sc_names.len()
    );
    for (s, l, e) in &sc_names {
        let _ = writeln!(o, "    ({s:?}, {l:?}, &{e:?}),");
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "/// Index of `Unknown` (`Zzzz`) in `SC_NAMES`.\npub(crate) const SC_UNKNOWN: u8 = {unknown};\n"
    );
    let sc_ranges = runs(&sc, |&v| v != unknown);
    let _ = writeln!(
        o,
        "/// Script ranges; code points outside are `Unknown`.\npub(crate) static SC_RANGES: [(u32, u32, u8); {}] = [",
        sc_ranges.len()
    );
    for (a, b, v) in &sc_ranges {
        let _ = writeln!(o, "    (0x{a:04X}, 0x{b:04X}, {v}),");
    }
    o.push_str("];\n\n");
    size += sc_ranges.len() * 12;
    let scx_ranges = runs(&scx, |&v| v != u16::MAX);
    let _ = writeln!(
        o,
        "/// Script_Extensions sets (indices into `SC_NAMES`).\npub(crate) static SCX_SETS: [&[u8]; {}] = [",
        scx_sets.len()
    );
    for s in &scx_sets {
        let _ = writeln!(o, "    &{s:?},");
        size += s.len() + 16;
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "/// Script_Extensions ranges (`SCX_SETS` index); elsewhere Script_Extensions is Script.\npub(crate) static SCX_RANGES: [(u32, u32, u16); {}] = [",
        scx_ranges.len()
    );
    for (a, b, v) in &scx_ranges {
        let _ = writeln!(o, "    (0x{a:04X}, 0x{b:04X}, {v}),");
    }
    o.push_str("];\n\n");
    size += scx_ranges.len() * 12;

    // Binary properties.
    let _ = writeln!(
        o,
        "/// Binary properties: (long name, other names, ranges).\npub(crate) static BINARY: [(&str, &[&str], &[(u32, u32)]); {}] = [",
        bins.len()
    );
    for (name, bits) in &bins {
        let aliases = prop_aliases
            .get(*name)
            .ok_or_else(|| format!("no short name for {name}"))?;
        let r = runs(bits, |&b| b);
        let _ = write!(o, "    ({name:?}, &{aliases:?}, &[");
        for (a, b, _) in &r {
            let _ = write!(o, "(0x{a:04X}, 0x{b:04X}), ");
        }
        o.push_str("]),\n");
        size += r.len() * 8 + 32;
    }
    o.push_str("];\n");

    eprintln!("gen unicode-js: {size} bytes of tables");
    if size > BUDGET {
        return Err(format!(
            "unicode-js tables are {size} bytes, over the {BUDGET} byte budget"
        ));
    }
    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(OUT),
        contents: o,
    }]))
}

/// Maximal runs of equal values for which `keep` holds: (start, end, value).
fn runs<T: Copy + PartialEq + std::fmt::Display>(
    v: &[T],
    keep: impl Fn(&T) -> bool,
) -> Vec<(u32, u32, T)> {
    let mut out: Vec<(u32, u32, T)> = Vec::new();
    for (cp, x) in v.iter().enumerate() {
        if !keep(x) {
            continue;
        }
        let cp = cp as u32;
        match out.last_mut() {
            Some(last) if last.1 + 1 == cp && last.2 == *x => last.1 = cp,
            _ => out.push((cp, cp, *x)),
        }
    }
    out
}

/// Lines without comments and blank lines.
fn data_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|l| {
        let l = l.split('#').next().unwrap_or("").trim();
        (!l.is_empty()).then_some(l)
    })
}

/// Without the cache: the hashes recorded in the committed file must match the lock.
fn offline_check(root: &Path) -> Result<Generated> {
    let lock = data::lock(root)?;
    let text = std::fs::read_to_string(root.join(OUT)).map_err(|e| {
        format!("{OUT}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen unicode-js`)")
    })?;
    let recorded: BTreeMap<&str, &str> = text
        .lines()
        .take_while(|l| l.starts_with("//"))
        .filter_map(|l| {
            let rest = l.split_once("source: ")?.1;
            let (name, hash) = rest.split_once(" sha256=")?;
            Some((name, hash.trim()))
        })
        .collect();
    for f in INPUTS {
        let name = format!("{UCD}{f}");
        let src = lock
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| format!("`{name}` is not listed in {}", data::LOCK_FILE))?;
        if recorded.get(name.as_str()) != Some(&src.sha256.as_str()) {
            return Err(format!(
                "{OUT}: source hash of {name} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen unicode-js`)",
                data::LOCK_FILE
            ));
        }
    }
    Ok(Generated::Skipped(
        "source hashes match the lock; run cargo xtask fetch-data for a full check".into(),
    ))
}

fn hex(s: &str) -> Result<u32> {
    let v = u32::from_str_radix(s.trim(), 16).map_err(|e| format!("bad code point `{s}`: {e}"))?;
    if v as usize >= N {
        return Err(format!("code point `{s}` out of range"));
    }
    Ok(v)
}

/// `XXXX` or `XXXX..YYYY`.
fn range(s: &str) -> Result<(u32, u32)> {
    let s = s.trim();
    let (a, b) = match s.split_once("..") {
        Some((a, b)) => (hex(a)?, hex(b)?),
        None => {
            let a = hex(s)?;
            (a, a)
        }
    };
    if a > b {
        return Err(format!("bad range `{s}`"));
    }
    Ok((a, b))
}
