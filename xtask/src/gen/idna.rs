//! Generator `idna` (phase-1 design §10.4, §11.4): UTS #46 and NFC tables for `resincore-url`.
//!
//! Inputs are the Unicode files locked in `xtask/data-sources.lock` and fetched into
//! `target/data-cache/` by `cargo xtask fetch-data`. Outputs:
//!
//! - `crates/resincore-url/src/idna/tables.rs`: static sorted arrays searched with binary
//!   search (no heap); the encodings are documented in the file and decoded by
//!   `crates/resincore-url/src/idna/{mapping,nfc,bidi,joiner}.rs`.
//! - `crates/resincore-url/tests/data/NormalizationTest-sample.txt`: every 16th test line of
//!   `NormalizationTest.txt` plus the Hangul, Thai and Vietnamese cases, for `cargo test`.
//!
//! Every table is decoded again here and compared with the parsed data for all
//! 0x110000 code points before anything is written.
//!
//! Without the cache, `--check` verifies that the `source:` hashes recorded in the
//! committed files match the lock file and reports SKIPPED.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Generated, Output, header};
use crate::Result;
use crate::data;

const VERSION: (u8, u8, u8) = (18, 0, 0);
const MAPPING: &str = "unicode-18.0.0/idna/IdnaMappingTable.txt";
const UNICODE_DATA: &str = "unicode-18.0.0/ucd/UnicodeData.txt";
const NORM_PROPS: &str = "unicode-18.0.0/ucd/DerivedNormalizationProps.txt";
const BIDI: &str = "unicode-18.0.0/ucd/extracted/DerivedBidiClass.txt";
const JOINING: &str = "unicode-18.0.0/ucd/extracted/DerivedJoiningType.txt";
const NORM_TEST: &str = data::NORMALIZATION_TEST;

const TABLES_PATH: &str = "crates/resincore-url/src/idna/tables.rs";
const SAMPLE_PATH: &str = "crates/resincore-url/tests/data/NormalizationTest-sample.txt";

const N: usize = 0x11_0000;

// Status codes of the mapping table (bits 29..31 of a value), shared with `mapping.rs`.
const ST_VALID: u32 = 0;
const ST_DEVIATION: u32 = 1;
const ST_DISALLOWED: u32 = 2;
const ST_IGNORED: u32 = 3;
const ST_MAPPED: u32 = 4;
const ST_MAPPED_DELTA: u32 = 5;
const ST_MAPPED_ALT: u32 = 6;

// Bidi classes (4 bits), shared with `bidi.rs`.
const BIDI_NAMES: &[(&str, &str, u32)] = &[
    ("L", "Left_To_Right", 0),
    ("R", "Right_To_Left", 1),
    ("AL", "Arabic_Letter", 2),
    ("AN", "Arabic_Number", 3),
    ("EN", "European_Number", 4),
    ("ES", "European_Separator", 5),
    ("CS", "Common_Separator", 6),
    ("ET", "European_Terminator", 7),
    ("ON", "Other_Neutral", 8),
    ("BN", "Boundary_Neutral", 9),
    ("NSM", "Nonspacing_Mark", 10),
];
/// Every other Bidi class (B, S, WS, LRE, LRO, RLE, RLO, PDF, LRI, RLI, FSI, PDI).
const BIDI_OTHER: u32 = 11;

// Joining types (3 bits), shared with `joiner.rs`. C (join causing) and U are "other".
const JT_OTHER: u32 = 0;
const JT_D: u32 = 1;
const JT_L: u32 = 2;
const JT_R: u32 = 3;
const JT_T: u32 = 4;

/// Produce the generated files for `idna`.
pub fn generate(root: &Path) -> Result<Generated> {
    let names = [MAPPING, UNICODE_DATA, NORM_PROPS, BIDI, JOINING, NORM_TEST];
    let mut inputs = BTreeMap::new();
    for name in names {
        match data::read_cached(root, name)? {
            Some(bytes) => {
                inputs.insert(name, bytes);
            }
            None => return offline_check(root),
        }
    }
    let text = |name: &str| -> Result<&str> {
        std::str::from_utf8(&inputs[name]).map_err(|e| format!("{name}: {e}"))
    };

    let mapping = parse_mapping(text(MAPPING)?)?;
    let ucd = parse_unicode_data(text(UNICODE_DATA)?)?;
    let (qc, fce) = parse_norm_props(text(NORM_PROPS)?)?;
    let bidi = parse_bidi(text(BIDI)?)?;
    let joining = parse_joining(text(JOINING)?)?;

    let mut out = header(
        "idna",
        &[
            (MAPPING, &inputs[MAPPING]),
            (UNICODE_DATA, &inputs[UNICODE_DATA]),
            (NORM_PROPS, &inputs[NORM_PROPS]),
            (BIDI, &inputs[BIDI]),
            (JOINING, &inputs[JOINING]),
        ],
    );
    let mut sizes = Vec::new();
    out.push_str(&format!(
        "//! Unicode {}.{}.{} data for UTS #46 processing and NFC normalization.\n\
         //!\n\
         //! Every table is a sorted static array searched with binary search. Range tables\n\
         //! hold `start << shift | value`, one entry per maximal run of equal values, and\n\
         //! the first entry starts at U+0000.\n\n\
         /// Unicode version of every table in this file.\n\
         #[allow(dead_code)] // documentation and tests\n\
         pub const UNICODE_VERSION: (u8, u8, u8) = ({}, {}, {});\n\n",
        VERSION.0, VERSION.1, VERSION.2, VERSION.0, VERSION.1, VERSION.2
    ));

    emit_mapping(&mapping, &mut out, &mut sizes)?;
    emit_decomposition(&ucd, &fce, &mut out, &mut sizes)?;
    emit_char_props(&ucd, &qc, &mut out, &mut sizes)?;
    emit_bidi_joining(&bidi, &joining, &mut out, &mut sizes)?;

    let total: usize = sizes.iter().map(|(_, s)| s).sum();
    for (name, size) in &sizes {
        eprintln!("gen idna: {name}: {size} bytes");
    }
    eprintln!(
        "gen idna: total {total} bytes ({:.1} KiB)",
        total as f64 / 1024.0
    );
    if total > 160 * 1024 {
        return Err(format!(
            "idna tables are {total} bytes, over the 160 KiB budget"
        ));
    }

    let tables = rustfmt(&out)?;
    let sample = normalization_sample(text(NORM_TEST)?, &inputs[NORM_TEST])?;
    Ok(Generated::Files(vec![
        Output {
            path: PathBuf::from(TABLES_PATH),
            contents: tables,
        },
        Output {
            path: PathBuf::from(SAMPLE_PATH),
            contents: sample,
        },
    ]))
}

/// Without the cache: the hashes recorded in the committed files must match the lock.
fn offline_check(root: &Path) -> Result<Generated> {
    let lock = data::lock(root)?;
    for (path, expected) in [
        (
            TABLES_PATH,
            &[MAPPING, UNICODE_DATA, NORM_PROPS, BIDI, JOINING][..],
        ),
        (SAMPLE_PATH, &[NORM_TEST][..]),
    ] {
        let text = std::fs::read_to_string(root.join(path)).map_err(|e| {
            format!("{path}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen idna`)")
        })?;
        let recorded: BTreeMap<&str, &str> = text
            .lines()
            .take_while(|l| l.starts_with("//") || l.starts_with('#'))
            .filter_map(|l| {
                let rest = l.split_once("source: ")?.1;
                let (name, hash) = rest.split_once(" sha256=")?;
                Some((name, hash))
            })
            .collect();
        for name in expected {
            let src = lock
                .iter()
                .find(|s| s.name == *name)
                .ok_or_else(|| format!("`{name}` is not listed in {}", data::LOCK_FILE))?;
            if recorded.get(name) != Some(&src.sha256.as_str()) {
                return Err(format!(
                    "{path}: source hash of {name} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen idna`)",
                    data::LOCK_FILE
                ));
            }
        }
    }
    Ok(Generated::Skipped(
        "source hashes match the lock; run cargo xtask fetch-data for a full check".into(),
    ))
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

fn hex(s: &str) -> Result<u32> {
    u32::from_str_radix(s.trim(), 16).map_err(|e| format!("bad code point `{s}`: {e}"))
}

/// `XXXX` or `XXXX..YYYY`.
fn range(s: &str) -> Result<(u32, u32)> {
    let s = s.trim();
    match s.split_once("..") {
        Some((a, b)) => Ok((hex(a)?, hex(b)?)),
        None => {
            let a = hex(s)?;
            Ok((a, a))
        }
    }
}

/// Data lines of a UCD file: fields split on `;`, comments removed.
fn data_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter_map(|l| {
        let l = l.split('#').next().unwrap_or("").trim();
        (!l.is_empty()).then(|| l.split(';').map(str::trim).collect())
    })
}

/// `@missing` lines of a UCD file: fields after `# @missing:`.
fn missing_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter_map(|l| {
        let rest = l.strip_prefix("# @missing:")?;
        Some(rest.split(';').map(str::trim).collect())
    })
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Status {
    Valid,
    Deviation,
    Disallowed,
    Ignored,
    Mapped(Vec<u32>),
}

fn parse_mapping(text: &str) -> Result<Vec<Status>> {
    let mut table: Vec<Option<Status>> = vec![None; N];
    for f in data_lines(text) {
        let (a, b) = range(f[0])?;
        let mapping = || -> Result<Vec<u32>> {
            f.get(2)
                .unwrap_or(&"")
                .split_whitespace()
                .map(hex)
                .collect()
        };
        let st = match f.get(1).copied() {
            Some("valid") => Status::Valid,
            Some("deviation") => Status::Deviation,
            Some("disallowed") => Status::Disallowed,
            Some("ignored") => Status::Ignored,
            Some("mapped") => Status::Mapped(mapping()?),
            other => return Err(format!("{MAPPING}: unknown status {other:?}")),
        };
        if let Status::Mapped(m) = &st {
            if m.is_empty() {
                return Err(format!("{MAPPING}: empty mapping at {a:04X}"));
            }
        }
        for cp in a..=b {
            table[cp as usize] = Some(st.clone());
        }
    }
    table
        .into_iter()
        .enumerate()
        .map(|(cp, s)| s.ok_or_else(|| format!("{MAPPING}: U+{cp:04X} missing")))
        .collect()
}

struct Ucd {
    ccc: Vec<u8>,
    is_mark: Vec<bool>,
    /// Single-level canonical decompositions.
    decomp: BTreeMap<u32, Vec<u32>>,
}

fn parse_unicode_data(text: &str) -> Result<Ucd> {
    let mut ucd = Ucd {
        ccc: vec![0; N],
        is_mark: vec![false; N],
        decomp: BTreeMap::new(),
    };
    for f in data_lines(text) {
        if f.len() < 6 {
            return Err(format!("{UNICODE_DATA}: short line"));
        }
        let cp = hex(f[0])?;
        let ccc: u8 = f[3]
            .parse()
            .map_err(|e| format!("{UNICODE_DATA}: ccc of {cp:04X}: {e}"))?;
        ucd.ccc[cp as usize] = ccc;
        ucd.is_mark[cp as usize] = f[2].starts_with('M');
        if f[1].ends_with(", First>") && (ccc != 0 || f[2].starts_with('M')) {
            return Err(format!("{UNICODE_DATA}: unexpected range at {cp:04X}"));
        }
        if !f[5].is_empty() && !f[5].starts_with('<') {
            let d = f[5]
                .split_whitespace()
                .map(hex)
                .collect::<Result<Vec<_>>>()?;
            ucd.decomp.insert(cp, d);
        }
    }
    Ok(ucd)
}

/// NFC_QC (0 = Yes, 1 = Maybe, 2 = No) and Full_Composition_Exclusion.
fn parse_norm_props(text: &str) -> Result<(Vec<u8>, Vec<bool>)> {
    let mut qc = vec![0u8; N];
    let mut fce = vec![false; N];
    for f in data_lines(text) {
        let (a, b) = range(f[0])?;
        match (f.get(1).copied(), f.get(2).copied()) {
            (Some("NFC_QC"), Some(v)) => {
                let v = match v {
                    "M" => 1,
                    "N" => 2,
                    _ => return Err(format!("{NORM_PROPS}: NFC_QC={v}")),
                };
                for cp in a..=b {
                    qc[cp as usize] = v;
                }
            }
            (Some("Full_Composition_Exclusion"), None) => {
                for cp in a..=b {
                    fce[cp as usize] = true;
                }
            }
            _ => {}
        }
    }
    Ok((qc, fce))
}

fn bidi_code(name: &str) -> u32 {
    BIDI_NAMES
        .iter()
        .find(|(s, l, _)| *s == name || *l == name)
        .map_or(BIDI_OTHER, |&(_, _, c)| c)
}

fn parse_bidi(text: &str) -> Result<Vec<u32>> {
    let mut t = vec![BIDI_OTHER; N];
    let mut missing = 0;
    for f in missing_lines(text) {
        let (a, b) = range(f[0])?;
        let v = bidi_code(f.get(1).copied().unwrap_or(""));
        for cp in a..=b {
            t[cp as usize] = v;
        }
        missing += 1;
    }
    if missing == 0 {
        return Err(format!("{BIDI}: no @missing lines"));
    }
    for f in data_lines(text) {
        let (a, b) = range(f[0])?;
        let v = bidi_code(f.get(1).copied().unwrap_or(""));
        for cp in a..=b {
            t[cp as usize] = v;
        }
    }
    Ok(t)
}

fn parse_joining(text: &str) -> Result<Vec<u32>> {
    let mut t = vec![JT_OTHER; N];
    for f in data_lines(text) {
        let (a, b) = range(f[0])?;
        let v = match f.get(1).copied() {
            Some("D") => JT_D,
            Some("L") => JT_L,
            Some("R") => JT_R,
            Some("T") => JT_T,
            Some("C" | "U") => JT_OTHER,
            other => return Err(format!("{JOINING}: unknown joining type {other:?}")),
        };
        for cp in a..=b {
            t[cp as usize] = v;
        }
    }
    Ok(t)
}

// ---------------------------------------------------------------------------
// Emitting
// ---------------------------------------------------------------------------

fn emit_u32_array(
    out: &mut String,
    sizes: &mut Vec<(String, usize)>,
    name: &str,
    doc: &str,
    values: &[u32],
) {
    for line in doc.lines() {
        out.push_str("/// ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("pub static {name}: [u32; {}] = [\n", values.len()));
    for v in values {
        out.push_str(&format!("0x{v:08X}, "));
    }
    out.push_str("\n];\n\n");
    sizes.push((name.to_owned(), values.len() * 4));
}

/// A `&str` literal written with escapes only, broken into lines with `\` continuations.
fn emit_str(out: &mut String, sizes: &mut Vec<(String, usize)>, name: &str, doc: &str, s: &str) {
    for line in doc.lines() {
        out.push_str("/// ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("pub static {name}: &str = \"\\\n"));
    for (i, c) in s.chars().enumerate() {
        if i > 0 && i % 12 == 0 {
            out.push_str("\\\n");
        }
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:X}}}", c as u32));
        }
    }
    out.push_str("\";\n\n");
    sizes.push((name.to_owned(), s.len()));
}

fn to_string(cps: &[u32]) -> Result<String> {
    cps.iter()
        .map(|&c| char::from_u32(c).ok_or_else(|| format!("bad scalar {c:X}")))
        .collect()
}

fn emit_mapping(
    table: &[Status],
    out: &mut String,
    sizes: &mut Vec<(String, usize)>,
) -> Result<()> {
    let mut starts = Vec::new();
    let mut values = Vec::new();
    let mut blob = String::new();
    let mut blob_index: BTreeMap<Vec<u32>, u32> = BTreeMap::new();
    let single = |cp: usize| match &table[cp] {
        Status::Mapped(m) if m.len() == 1 => Some(m[0]),
        _ => None,
    };
    let mut cp = 0usize;
    while cp < N {
        let start = cp;
        let value = match &table[cp] {
            Status::Mapped(m) => {
                // A run where each code point maps to the next code point of a run.
                let mut end = cp;
                if let Some(t) = single(cp) {
                    while end + 1 < N && single(end + 1) == Some(t + (end + 1 - cp) as u32) {
                        end += 1;
                    }
                }
                if end > cp {
                    cp = end + 1;
                    (ST_MAPPED_DELTA << 29) | m[0]
                } else {
                    // Alternating "upper maps to the next code point, lower is valid".
                    let mut end = cp;
                    while end + 1 < N
                        && single(end) == Some(end as u32 + 1)
                        && table[end + 1] == Status::Valid
                    {
                        if end + 2 < N && single(end + 2) == Some(end as u32 + 3) {
                            end += 2;
                        } else {
                            end += 1;
                            break;
                        }
                    }
                    if end > cp + 1 {
                        cp = end + 1;
                        ST_MAPPED_ALT << 29
                    } else {
                        let mut end = cp;
                        while end + 1 < N && table[end + 1] == table[cp] {
                            end += 1;
                        }
                        cp = end + 1;
                        let s = to_string(m)?;
                        let offset = match blob_index.get(m) {
                            Some(&o) => o,
                            None => {
                                let o = blob.len() as u32;
                                blob.push_str(&s);
                                blob_index.insert(m.clone(), o);
                                o
                            }
                        };
                        if offset >= 1 << 16 || s.len() >= 1 << 6 {
                            return Err("mapping blob too large for the packed format".into());
                        }
                        (ST_MAPPED << 29) | ((s.len() as u32) << 16) | offset
                    }
                }
            }
            other => {
                let code = match other {
                    Status::Valid => ST_VALID,
                    Status::Deviation => ST_DEVIATION,
                    Status::Disallowed => ST_DISALLOWED,
                    _ => ST_IGNORED,
                };
                while cp < N && table[cp] == *other {
                    cp += 1;
                }
                code << 29
            }
        };
        starts.push(start as u32);
        values.push(value);
    }

    // Self-check: decode every code point.
    for c in 0..N as u32 {
        let i = starts.partition_point(|&s| s <= c) - 1;
        let (start, v) = (starts[i], values[i]);
        let decoded = match v >> 29 {
            ST_VALID => Status::Valid,
            ST_DEVIATION => Status::Deviation,
            ST_DISALLOWED => Status::Disallowed,
            ST_IGNORED => Status::Ignored,
            ST_MAPPED => {
                let off = (v & 0xFFFF) as usize;
                let len = ((v >> 16) & 0x3F) as usize;
                Status::Mapped(blob[off..off + len].chars().map(|c| c as u32).collect())
            }
            ST_MAPPED_DELTA => Status::Mapped(vec![(v & 0x1F_FFFF) + (c - start)]),
            ST_MAPPED_ALT if (c - start) % 2 == 0 => Status::Mapped(vec![c + 1]),
            ST_MAPPED_ALT => Status::Valid,
            _ => return Err("bad status".into()),
        };
        if decoded != table[c as usize] {
            return Err(format!("mapping table self-check failed at U+{c:04X}"));
        }
    }

    emit_u32_array(
        out,
        sizes,
        "MAPPING_STARTS",
        "First code point of each range of the IDNA mapping table.",
        &starts,
    );
    emit_u32_array(
        out,
        sizes,
        "MAPPING_VALUES",
        "Per range: status in bits 29..31 (0 valid, 1 deviation, 2 disallowed, 3 ignored,\n\
         4 mapped: length in bits 16..21 and offset in bits 0..15 of `MAPPING_BLOB`,\n\
         5 mapped by delta: code point `c` maps to `(value & 0x1FFFFF) + (c - start)`,\n\
         6 alternating: even offsets from the start map to `c + 1`, odd offsets are valid).",
        &values,
    );
    emit_str(
        out,
        sizes,
        "MAPPING_BLOB",
        "Replacement strings of `mapped` ranges, concatenated (UTF-8).",
        &blob,
    );
    Ok(())
}

fn emit_decomposition(
    ucd: &Ucd,
    fce: &[bool],
    out: &mut String,
    sizes: &mut Vec<(String, usize)>,
) -> Result<()> {
    // Fully expanded canonical decompositions.
    fn expand(ucd: &Ucd, cp: u32, out: &mut Vec<u32>, depth: u32) -> Result<()> {
        if depth > 8 {
            return Err(format!("decomposition of {cp:04X} too deep"));
        }
        match ucd.decomp.get(&cp) {
            Some(d) => {
                for &c in d {
                    expand(ucd, c, out, depth + 1)?;
                }
            }
            None => out.push(cp),
        }
        Ok(())
    }
    let mut cps = Vec::new();
    let mut vals = Vec::new();
    let mut blob = String::new();
    for &cp in ucd.decomp.keys() {
        if (0xAC00..0xAC00 + 11172).contains(&cp) {
            return Err("UnicodeData.txt lists a Hangul syllable decomposition".into());
        }
        let mut full = Vec::new();
        expand(ucd, cp, &mut full, 0)?;
        let s = to_string(&full)?;
        if blob.len() >= 1 << 24 || s.len() >= 1 << 8 {
            return Err("decomposition blob too large".into());
        }
        cps.push(cp);
        vals.push(((blob.len() as u32) << 8) | s.len() as u32);
        blob.push_str(&s);
    }
    emit_u32_array(
        out,
        sizes,
        "DECOMP_CPS",
        "Code points with a canonical decomposition (Hangul syllables are computed).",
        &cps,
    );
    emit_u32_array(
        out,
        sizes,
        "DECOMP_VALUES",
        "Per entry of `DECOMP_CPS`: `offset << 8 | length` of its fully expanded\n\
         decomposition in `DECOMP_BLOB`.",
        &vals,
    );
    emit_str(
        out,
        sizes,
        "DECOMP_BLOB",
        "Fully expanded canonical decompositions, concatenated (UTF-8).",
        &blob,
    );

    // Primary composites: canonical pairs that are not excluded from composition.
    let mut pairs: Vec<(u32, u32, u32)> = Vec::new();
    for (&cp, d) in &ucd.decomp {
        if d.len() == 2 && !fce[cp as usize] {
            if ucd.ccc[d[0] as usize] != 0 {
                return Err(format!("composite {cp:04X} starts with a non-starter"));
            }
            pairs.push((d[0], d[1], cp));
        } else if d.len() > 2 {
            return Err(format!(
                "canonical decomposition of {cp:04X} is longer than 2"
            ));
        }
    }
    let seconds: Vec<u32> = pairs
        .iter()
        .map(|p| p.1)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if seconds.len() >= 1 << 11 {
        return Err("too many distinct second characters".into());
    }
    let mut keyed: Vec<(u32, u32)> = pairs
        .iter()
        .map(|&(a, b, c)| {
            let bi = seconds.binary_search(&b).unwrap_or(0) as u32;
            ((bi << 21) | a, c)
        })
        .collect();
    keyed.sort_unstable();
    emit_u32_array(
        out,
        sizes,
        "COMP_SECOND",
        "Second characters of primary composites (Hangul excluded).",
        &seconds,
    );
    emit_u32_array(
        out,
        sizes,
        "COMP_KEYS",
        "Primary composite pairs: `index of the second character in COMP_SECOND << 21 | first`.",
        &keyed.iter().map(|k| k.0).collect::<Vec<_>>(),
    );
    emit_u32_array(
        out,
        sizes,
        "COMP_VALUES",
        "Per entry of `COMP_KEYS`: the primary composite.",
        &keyed.iter().map(|k| k.1).collect::<Vec<_>>(),
    );
    Ok(())
}

/// Range table: one `start << shift | value` per maximal run.
fn ranges(values: &[u32], shift: u32) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    let mut prev = None;
    for (cp, &v) in values.iter().enumerate() {
        if prev != Some(v) {
            if v >= 1 << shift || (cp as u64) << shift > u64::from(u32::MAX) {
                return Err("range table value does not fit".into());
            }
            out.push(((cp as u32) << shift) | v);
            prev = Some(v);
        }
    }
    // Self-check.
    for (cp, &v) in values.iter().enumerate() {
        let i = out.partition_point(|&e| (e >> shift) <= cp as u32) - 1;
        if out[i] & ((1 << shift) - 1) != v {
            return Err(format!("range table self-check failed at U+{cp:04X}"));
        }
    }
    Ok(out)
}

fn emit_char_props(
    ucd: &Ucd,
    qc: &[u8],
    out: &mut String,
    sizes: &mut Vec<(String, usize)>,
) -> Result<()> {
    let values: Vec<u32> = (0..N)
        .map(|cp| {
            (u32::from(ucd.is_mark[cp]) << 10) | (u32::from(qc[cp]) << 8) | u32::from(ucd.ccc[cp])
        })
        .collect();
    let table = ranges(&values, 11)?;
    emit_u32_array(
        out,
        sizes,
        "CHAR_PROPS",
        "Range table, `start << 11 | value`: bit 10 General_Category=Mark, bits 8..9\n\
         NFC_Quick_Check (0 yes, 1 maybe, 2 no), bits 0..7 Canonical_Combining_Class.",
        &table,
    );
    Ok(())
}

fn emit_bidi_joining(
    bidi: &[u32],
    joining: &[u32],
    out: &mut String,
    sizes: &mut Vec<(String, usize)>,
) -> Result<()> {
    let values: Vec<u32> = (0..N).map(|cp| (joining[cp] << 4) | bidi[cp]).collect();
    let table = ranges(&values, 8)?;
    emit_u32_array(
        out,
        sizes,
        "BIDI_JOINING",
        "Range table, `start << 8 | value`: bits 4..6 Joining_Type (0 other, 1 D, 2 L, 3 R,\n\
         4 T), bits 0..3 Bidi_Class (0 L, 1 R, 2 AL, 3 AN, 4 EN, 5 ES, 6 CS, 7 ET, 8 ON,\n\
         9 BN, 10 NSM, 11 any other class).",
        &table,
    );
    Ok(())
}

/// Format generated Rust with `rustfmt` so `cargo fmt --check` accepts it.
fn rustfmt(src: &str) -> Result<String> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("rustfmt: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("rustfmt: no stdin")?
        .write_all(src.as_bytes())
        .map_err(|e| format!("rustfmt: {e}"))?;
    let output = child
        .wait_with_output()
        .map_err(|e| format!("rustfmt: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "rustfmt failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout)
        .map(|s| s.replace("\r\n", "\n"))
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// NormalizationTest sample
// ---------------------------------------------------------------------------

fn is_hangul_jamo(c: u32) -> bool {
    matches!(c, 0x1100..=0x11FF | 0xA960..=0xA97F | 0xD7B0..=0xD7FF)
}

fn is_hangul_syllable(c: u32) -> bool {
    (0xAC00..0xAC00 + 11172).contains(&c)
}

fn is_thai(c: u32) -> bool {
    (0x0E00..=0x0E7F).contains(&c)
}

fn is_vietnamese(c: u32) -> bool {
    matches!(
        c,
        0x1EA0..=0x1EF9 | 0x01A0 | 0x01A1 | 0x01AF | 0x01B0 | 0x0309 | 0x031B | 0x0323
    )
}

fn normalization_sample(text: &str, bytes: &[u8]) -> Result<String> {
    let src = format!(
        "https://www.unicode.org/Public/{}.{}.{}/ucd/NormalizationTest.txt",
        VERSION.0, VERSION.1, VERSION.2
    );
    let mut out = String::new();
    out.push_str("# @generated by: cargo xtask gen idna\n");
    out.push_str(&format!(
        "# source: {NORM_TEST} sha256={}\n",
        super::sha256_hex(bytes)
    ));
    out.push_str(&format!("# url: {src}\n"));
    out.push_str(
        "# Do not edit by hand. Unicode License v3 (https://www.unicode.org/license.txt).\n\
         #\n\
         # A sample of NormalizationTest.txt for `cargo test -p resincore-url`: every 16th test\n\
         # line, plus every line with conjoining Hangul jamo, Hangul syllables outside Part 1,\n\
         # Thai, or Vietnamese letters and marks in its first column. The whole file is run by\n\
         # `cargo xtask verify-unicode`. Format: source; NFC; NFD; NFKC; NFKD (hex).\n",
    );
    let mut part = String::new();
    let mut index = 0usize;
    let mut kept = 0usize;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if line.starts_with("@Part") {
            part = line.split_whitespace().next().unwrap_or("").to_owned();
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let first = line.split(';').next().unwrap_or("");
        let cps = first
            .split_whitespace()
            .map(hex)
            .collect::<Result<Vec<_>>>()?;
        let special = cps.iter().any(|&c| {
            is_hangul_jamo(c)
                || (is_hangul_syllable(c) && part != "@Part1")
                || is_thai(c)
                || is_vietnamese(c)
        });
        if index % 16 == 0 || special {
            out.push_str(line);
            out.push('\n');
            kept += 1;
        }
        index += 1;
    }
    eprintln!("gen idna: NormalizationTest sample keeps {kept} of {index} lines");
    Ok(out)
}
