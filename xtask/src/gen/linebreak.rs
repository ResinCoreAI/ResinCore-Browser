//! Generator `linebreak` (phase-2 design §6): character properties for UAX #14 line breaking
//! and UAX #29 grapheme clusters in `resincore-text`, plus the offline copies of the Unicode
//! conformance tests.
//!
//! Inputs (Unicode 18.0.0, locked in `xtask/data-sources.lock`, fetched by
//! `cargo xtask fetch-data`):
//!
//! - `LineBreak.txt`: Line_Break. The file lists the unassigned code points that default to
//!   ID or PR as data lines; everything unlisted takes its `@missing` value, XX.
//! - `EastAsianWidth.txt`: East_Asian_Width F, W or H (rules LB19a and LB30).
//! - `UnicodeData.txt`: General_Category Mn/Mc (SA resolution in LB1), Pi/Pf (LB15a/b, LB19),
//!   Cn (LB30b).
//! - `emoji-data.txt`: Extended_Pictographic (LB30b, GB11).
//! - `GraphemeBreakProperty.txt`: Grapheme_Cluster_Break.
//! - `DerivedCoreProperties.txt`: Indic_Conjunct_Break (GB9c).
//!
//! Outputs:
//!
//! - `crates/resincore-text/src/linebreak/tables.rs`: a two-stage lookup table. `STAGE1` maps
//!   each block of 64 code points to a block of `STAGE2`, whose entries index `VALUES`.
//!   The layout of a value is documented in the generated file and mirrored in
//!   `resincore-text`'s `linebreak::props`. Every code point is decoded again here and compared
//!   with the parsed data before anything is written.
//! - `crates/resincore-text/tests/data/unicode/{LineBreakTest,GraphemeBreakTest}.txt`: every test
//!   line of the Unicode files with the comments removed, for `cargo test` without the cache
//!   (ADR 0019). The full files are read from the cache when present.
//!
//! Without the cache, `--check` verifies that the `source:` hashes recorded in the committed
//! files match the lock file and reports SKIPPED.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Generated, Output, header, sha256_hex};
use crate::Result;
use crate::data;

const VERSION: (u8, u8, u8) = (18, 0, 0);
const LINE_BREAK: &str = "unicode-18.0.0/ucd/LineBreak.txt";
const EAST_ASIAN_WIDTH: &str = "unicode-18.0.0/ucd/EastAsianWidth.txt";
const UNICODE_DATA: &str = "unicode-18.0.0/ucd/UnicodeData.txt";
const EMOJI_DATA: &str = "unicode-18.0.0/ucd/emoji/emoji-data.txt";
const GRAPHEME: &str = "unicode-18.0.0/ucd/auxiliary/GraphemeBreakProperty.txt";
const DERIVED_CORE: &str = "unicode-18.0.0/ucd/DerivedCoreProperties.txt";
const LB_TEST: &str = "unicode-18.0.0/ucd/auxiliary/LineBreakTest.txt";
const GB_TEST: &str = "unicode-18.0.0/ucd/auxiliary/GraphemeBreakTest.txt";

const TABLE_INPUTS: [&str; 6] = [
    LINE_BREAK,
    EAST_ASIAN_WIDTH,
    UNICODE_DATA,
    EMOJI_DATA,
    GRAPHEME,
    DERIVED_CORE,
];

const TABLE_PATH: &str = "crates/resincore-text/src/linebreak/tables.rs";
const LB_TEST_PATH: &str = "crates/resincore-text/tests/data/unicode/LineBreakTest.txt";
const GB_TEST_PATH: &str = "crates/resincore-text/tests/data/unicode/GraphemeBreakTest.txt";

const N: usize = 0x11_0000;
/// Code points per `STAGE2` block.
const BLOCK: usize = 64;
/// Size budget of the three arrays together, in bytes.
const BUDGET: usize = 72 * 1024;

/// Line_Break values in the order of `resincore-text`'s `Lb` enum.
pub const LB_NAMES: [&str; 49] = [
    "XX", "AI", "AK", "AL", "AP", "AS", "B2", "BA", "BB", "BK", "CB", "CJ", "CL", "CM", "CP", "CR",
    "EB", "EM", "EX", "GL", "H2", "H3", "HH", "HL", "HY", "ID", "IN", "IS", "JL", "JT", "JV", "LF",
    "NL", "NS", "NU", "OP", "PO", "PR", "QU", "RI", "SA", "SG", "SP", "SY", "VF", "VI", "WJ", "ZW",
    "ZWJ",
];

/// Grapheme_Cluster_Break values in the order of `resincore-text`'s `Gcb` enum.
pub const GCB_NAMES: [&str; 14] = [
    "Other",
    "CR",
    "LF",
    "Control",
    "Extend",
    "ZWJ",
    "Regional_Indicator",
    "Prepend",
    "SpacingMark",
    "L",
    "V",
    "T",
    "LV",
    "LVT",
];

/// Indic_Conjunct_Break values in the order of `resincore-text`'s `InCb` enum.
pub const INCB_NAMES: [&str; 4] = ["None", "Linker", "Consonant", "Extend"];

// Bit layout of a value (keep in sync with `resincore-text/src/linebreak/props.rs`).
const LB_MASK: u32 = 0x3F;
const EA_BIT: u32 = 1 << 6;
const EXTPICT_BIT: u32 = 1 << 7;
const CN_BIT: u32 = 1 << 8;
const PI_BIT: u32 = 1 << 9;
const PF_BIT: u32 = 1 << 10;
const MARK_BIT: u32 = 1 << 11;
const GCB_SHIFT: u32 = 12;
const INCB_SHIFT: u32 = 16;

/// Produce the generated files for `linebreak`.
pub fn generate(root: &Path) -> Result<Generated> {
    let mut inputs: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for name in TABLE_INPUTS.iter().chain([LB_TEST, GB_TEST].iter()) {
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

    let lb = parse_line_break(text(LINE_BREAK)?)?;
    let ea = parse_east_asian(text(EAST_ASIAN_WIDTH)?)?;
    let gc = parse_general_category(text(UNICODE_DATA)?)?;
    let extpict = parse_binary(text(EMOJI_DATA)?, "Extended_Pictographic", EMOJI_DATA)?;
    let gcb = parse_enum(text(GRAPHEME)?, &GCB_NAMES, None, GRAPHEME)?;
    let incb = parse_enum(text(DERIVED_CORE)?, &INCB_NAMES, Some("InCB"), DERIVED_CORE)?;

    let values: Vec<u32> = (0..N)
        .map(|cp| {
            let mut v = u32::from(lb[cp]);
            if ea[cp] {
                v |= EA_BIT;
            }
            if extpict[cp] {
                v |= EXTPICT_BIT;
            }
            match gc[cp] {
                Gc::Cn => v |= CN_BIT,
                Gc::Pi => v |= PI_BIT,
                Gc::Pf => v |= PF_BIT,
                Gc::Mark => v |= MARK_BIT,
                Gc::Other => {}
            }
            v | (u32::from(gcb[cp]) << GCB_SHIFT) | (u32::from(incb[cp]) << INCB_SHIFT)
        })
        .collect();

    let tables = build_tables(&values)?;
    tables.verify(&values)?;
    spot_check(&tables)?;
    let size = tables.size();
    eprintln!(
        "gen linebreak: {} values, {} stage-1 entries, {} stage-2 entries, {size} bytes",
        tables.values.len(),
        tables.stage1.len(),
        tables.stage2.len()
    );
    if size > BUDGET {
        return Err(format!(
            "linebreak tables are {size} bytes, over the {BUDGET} byte budget"
        ));
    }

    let sources: Vec<(&str, &[u8])> = TABLE_INPUTS
        .iter()
        .map(|n| (*n, inputs[n].as_slice()))
        .collect();
    let table_rs = emit_tables(&tables, &sources)?;
    let lb_test = test_copy(LB_TEST, &inputs[LB_TEST], text(LB_TEST)?, 19_346)?;
    let gb_test = test_copy(GB_TEST, &inputs[GB_TEST], text(GB_TEST)?, 853)?;

    Ok(Generated::Files(vec![
        Output {
            path: PathBuf::from(TABLE_PATH),
            contents: table_rs,
        },
        Output {
            path: PathBuf::from(LB_TEST_PATH),
            contents: lb_test,
        },
        Output {
            path: PathBuf::from(GB_TEST_PATH),
            contents: gb_test,
        },
    ]))
}

/// Without the cache: the hashes recorded in the committed files must match the lock.
fn offline_check(root: &Path) -> Result<Generated> {
    let lock = data::lock(root)?;
    for (path, expected) in [
        (TABLE_PATH, &TABLE_INPUTS[..]),
        (LB_TEST_PATH, &[LB_TEST][..]),
        (GB_TEST_PATH, &[GB_TEST][..]),
    ] {
        let text = std::fs::read_to_string(root.join(path)).map_err(|e| {
            format!("{path}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen linebreak`)")
        })?;
        let recorded: BTreeMap<&str, &str> = text
            .lines()
            .take_while(|l| l.starts_with("//") || l.starts_with('#'))
            .filter_map(|l| {
                let rest = l.split_once("source: ")?.1;
                let (name, hash) = rest.split_once(" sha256=")?;
                Some((name, hash.trim()))
            })
            .collect();
        for name in expected {
            let src = lock
                .iter()
                .find(|s| s.name == *name)
                .ok_or_else(|| format!("`{name}` is not listed in {}", data::LOCK_FILE))?;
            if recorded.get(name) != Some(&src.sha256.as_str()) {
                return Err(format!(
                    "{path}: source hash of {name} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen linebreak`)",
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

/// Data lines of a UCD file: fields split on `;`, comments removed.
fn data_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter_map(|l| {
        let l = l.split('#').next().unwrap_or("").trim();
        (!l.is_empty()).then(|| l.split(';').map(str::trim).collect())
    })
}

/// `# @missing:` lines: fields split on `;`.
fn missing_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter_map(|l| {
        let rest = l.strip_prefix("# @missing:")?;
        Some(rest.split(';').map(str::trim).collect())
    })
}

fn lb_index(name: &str, file: &str) -> Result<u8> {
    LB_NAMES
        .iter()
        .position(|n| *n == name)
        .map(|i| i as u8)
        .ok_or_else(|| format!("{file}: unknown Line_Break value `{name}`"))
}

fn parse_line_break(text: &str) -> Result<Vec<u8>> {
    let mut out = vec![0u8; N];
    let mut missing = 0;
    for f in missing_lines(text) {
        let [r, v] = f[..] else {
            return Err(format!("{LINE_BREAK}: bad @missing line"));
        };
        let (a, b) = range(r)?;
        let v = lb_index(v, LINE_BREAK)?;
        out[a as usize..=b as usize].fill(v);
        missing += 1;
    }
    if missing == 0 {
        return Err(format!("{LINE_BREAK}: no @missing line"));
    }
    // The unassigned ranges that the header says default to ID or PR are listed explicitly
    // as data lines in this version (e.g. `1F02C..1F02F ; ID # Cn`), and LineBreakTest
    // treats the unlisted ones inside the header's plane-1 ranges (U+1F8FF) as XX. So only
    // the data lines and `@missing` apply.
    for f in data_lines(text) {
        let [r, v] = f[..] else {
            return Err(format!("{LINE_BREAK}: expected 2 fields"));
        };
        let (a, b) = range(r)?;
        let v = lb_index(v, LINE_BREAK)?;
        out[a as usize..=b as usize].fill(v);
    }
    Ok(out)
}

/// East_Asian_Width F, W or H, with the file's `@missing` defaults.
fn parse_east_asian(text: &str) -> Result<Vec<bool>> {
    let value = |v: &str| -> Result<bool> {
        match v {
            "F" | "W" | "H" => Ok(true),
            "A" | "N" | "Na" => Ok(false),
            other => Err(format!("{EAST_ASIAN_WIDTH}: unknown value `{other}`")),
        }
    };
    let mut out = vec![false; N];
    let mut missing = 0;
    for f in missing_lines(text) {
        let [r, v] = f[..] else {
            return Err(format!("{EAST_ASIAN_WIDTH}: bad @missing line"));
        };
        let (a, b) = range(r)?;
        out[a as usize..=b as usize].fill(value(v)?);
        missing += 1;
    }
    if missing == 0 {
        return Err(format!("{EAST_ASIAN_WIDTH}: no @missing line"));
    }
    for f in data_lines(text) {
        let [r, v] = f[..] else {
            return Err(format!("{EAST_ASIAN_WIDTH}: expected 2 fields"));
        };
        let (a, b) = range(r)?;
        out[a as usize..=b as usize].fill(value(v)?);
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gc {
    Other,
    Cn,
    Pi,
    Pf,
    /// Mn or Mc.
    Mark,
}

fn parse_general_category(text: &str) -> Result<Vec<Gc>> {
    let mut out = vec![Gc::Cn; N];
    let mut range_start: Option<(u32, String)> = None;
    for f in data_lines(text) {
        if f.len() < 3 {
            return Err(format!("{UNICODE_DATA}: short line"));
        }
        let cp = hex(f[0])?;
        let gc = match f[2] {
            "Pi" => Gc::Pi,
            "Pf" => Gc::Pf,
            "Mn" | "Mc" => Gc::Mark,
            "Cn" => Gc::Cn,
            _ => Gc::Other,
        };
        if f[1].ends_with(", First>") {
            range_start = Some((cp, f[2].to_owned()));
            continue;
        }
        if f[1].ends_with(", Last>") {
            let (start, start_gc) = range_start
                .take()
                .ok_or_else(|| format!("{UNICODE_DATA}: range end {cp:04X} without start"))?;
            if start_gc != f[2] || start > cp {
                return Err(format!("{UNICODE_DATA}: bad range {start:04X}..{cp:04X}"));
            }
            out[start as usize..=cp as usize].fill(gc);
            continue;
        }
        out[cp as usize] = gc;
    }
    if range_start.is_some() {
        return Err(format!("{UNICODE_DATA}: unterminated range"));
    }
    Ok(out)
}

/// A binary property listed as `range ; Name`.
fn parse_binary(text: &str, property: &str, file: &str) -> Result<Vec<bool>> {
    let mut out = vec![false; N];
    let mut seen = 0;
    for f in data_lines(text) {
        if f.len() < 2 {
            return Err(format!("{file}: short line"));
        }
        if f[1] == property {
            let (a, b) = range(f[0])?;
            out[a as usize..=b as usize].fill(true);
            seen += 1;
        }
    }
    if seen == 0 {
        return Err(format!("{file}: no `{property}` lines"));
    }
    Ok(out)
}

/// An enumerated property: `range ; Value` or, with `prefix`, `range ; Prefix ; Value`.
/// Unlisted code points take index 0.
fn parse_enum(text: &str, names: &[&str], prefix: Option<&str>, file: &str) -> Result<Vec<u8>> {
    let mut out = vec![0u8; N];
    let mut seen = 0;
    for f in data_lines(text) {
        let (r, v) = match (prefix, &f[..]) {
            (None, [r, v]) => (*r, *v),
            (Some(p), [r, q, v]) if q == &p => (*r, *v),
            (Some(_), _) => continue,
            (None, _) => return Err(format!("{file}: expected 2 fields")),
        };
        let idx = names
            .iter()
            .position(|n| *n == v)
            .ok_or_else(|| format!("{file}: unknown value `{v}`"))?;
        let (a, b) = range(r)?;
        out[a as usize..=b as usize].fill(idx as u8);
        seen += 1;
    }
    if seen == 0 {
        return Err(format!("{file}: no data lines"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

struct Tables {
    values: Vec<u32>,
    stage1: Vec<u16>,
    stage2: Vec<u8>,
}

impl Tables {
    fn lookup(&self, cp: u32) -> u32 {
        let block = self.stage1[cp as usize / BLOCK] as usize;
        let idx = self.stage2[block * BLOCK + cp as usize % BLOCK] as usize;
        self.values[idx]
    }

    fn size(&self) -> usize {
        self.values.len() * 4 + self.stage1.len() * 2 + self.stage2.len()
    }

    fn verify(&self, values: &[u32]) -> Result<()> {
        for (cp, &v) in values.iter().enumerate() {
            let got = self.lookup(cp as u32);
            if got != v {
                return Err(format!(
                    "linebreak table: U+{cp:04X} decodes to {got:#x}, data says {v:#x}"
                ));
            }
        }
        Ok(())
    }
}

fn build_tables(values: &[u32]) -> Result<Tables> {
    let mut distinct: Vec<u32> = values.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() > 256 {
        return Err("more than 256 distinct property values".into());
    }
    let index: HashMap<u32, u8> = distinct
        .iter()
        .enumerate()
        .map(|(i, &v)| (v, i as u8))
        .collect();
    let mut blocks: HashMap<Vec<u8>, u16> = HashMap::new();
    let mut stage1 = Vec::with_capacity(N / BLOCK);
    let mut stage2: Vec<u8> = Vec::new();
    for chunk in values.chunks(BLOCK) {
        let block: Vec<u8> = chunk.iter().map(|v| index[v]).collect();
        let next = (stage2.len() / BLOCK) as u16;
        let id = *blocks.entry(block.clone()).or_insert_with(|| {
            stage2.extend_from_slice(&block);
            next
        });
        stage1.push(id);
    }
    if stage2.len() / BLOCK > usize::from(u16::MAX) {
        return Err("too many stage-2 blocks".into());
    }
    Ok(Tables {
        values: distinct,
        stage1,
        stage2,
    })
}

/// Known values, so a parsing mistake cannot pass `verify` unnoticed.
fn spot_check(t: &Tables) -> Result<()> {
    let lb = |cp: u32| LB_NAMES[(t.lookup(cp) & LB_MASK) as usize];
    let gcb = |cp: u32| GCB_NAMES[((t.lookup(cp) >> GCB_SHIFT) & 0xF) as usize];
    let incb = |cp: u32| INCB_NAMES[((t.lookup(cp) >> INCB_SHIFT) & 0x3) as usize];
    let flag = |cp: u32, bit: u32| t.lookup(cp) & bit != 0;
    let cases: &[(u32, &str)] = &[
        (0x0020, "SP"),
        (0x000A, "LF"),
        (0x0041, "AL"),
        (0x0E01, "SA"),
        (0x0E31, "SA"),
        (0x0E50, "NU"),
        (0x0E5A, "BA"),
        (0x200B, "ZW"),
        (0x200D, "ZWJ"),
        (0x2060, "WJ"),
        (0x3041, "CJ"),
        (0x4E00, "ID"),
        (0x4DC0, "AL"),
        (0x9FFF, "ID"),
        (0x20CF, "PR"),
        (0x2FFFD, "ID"),
        (0x1F600, "ID"),
        (0x1F3FB, "EM"),
        (0x1F1E6, "RI"),
        (0xAC00, "H2"),
        (0xAC01, "H3"),
        (0x2010, "HH"),
        (0x25CC, "AL"),
        (0xE0001, "CM"),
        (0x10FFFF, "XX"),
    ];
    for &(cp, want) in cases {
        if lb(cp) != want {
            return Err(format!("U+{cp:04X}: Line_Break {} expected {want}", lb(cp)));
        }
    }
    let gcases: &[(u32, &str)] = &[
        (0x000D, "CR"),
        (0x0E31, "Extend"),
        (0x0E33, "SpacingMark"),
        (0x0E40, "Other"),
        (0x200D, "ZWJ"),
        (0x1100, "L"),
        (0xAC00, "LV"),
        (0xAC01, "LVT"),
        (0x1F1E6, "Regional_Indicator"),
        (0x0600, "Prepend"),
    ];
    for &(cp, want) in gcases {
        if gcb(cp) != want {
            return Err(format!("U+{cp:04X}: GCB {} expected {want}", gcb(cp)));
        }
    }
    if incb(0x094D) != "Linker" || incb(0x0915) != "Consonant" || incb(0x200D) != "Extend" {
        return Err("InCB spot check failed".into());
    }
    let checks = [
        (0x3000, EA_BIT, true),
        (0x0041, EA_BIT, false),
        (0x1F600, EXTPICT_BIT, true),
        (0x0378, CN_BIT, true),
        (0x00AB, PI_BIT, true),
        (0x00BB, PF_BIT, true),
        (0x0E31, MARK_BIT, true),
        (0x0E01, MARK_BIT, false),
    ];
    for (cp, bit, want) in checks {
        if flag(cp, bit) != want {
            return Err(format!("U+{cp:04X}: flag {bit:#x} expected {want}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Emitting
// ---------------------------------------------------------------------------

fn emit_array<T: std::fmt::Display>(
    out: &mut String,
    name: &str,
    ty: &str,
    doc: &str,
    values: &[T],
    per_line: usize,
) {
    for line in doc.lines() {
        out.push_str("/// ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("#[rustfmt::skip]\n");
    out.push_str(&format!(
        "pub(crate) static {name}: [{ty}; {}] = [\n",
        values.len()
    ));
    for chunk in values.chunks(per_line) {
        out.push_str("   ");
        for v in chunk {
            out.push_str(&format!(" {v},"));
        }
        out.push('\n');
    }
    out.push_str("];\n\n");
}

fn emit_tables(t: &Tables, sources: &[(&str, &[u8])]) -> Result<String> {
    let mut out = header("linebreak", sources);
    out.push_str(&format!(
        "//! Unicode {}.{}.{} character properties for line breaking and grapheme clusters\n\
         //! (phase-2 design §6).\n\
         //!\n\
         //! A value packs: bits 0..6 Line_Break (index into `LB_NAMES`), bit 6 East_Asian_Width\n\
         //! F/W/H, bit 7 Extended_Pictographic, bit 8 General_Category Cn, bit 9 Pi, bit 10 Pf,\n\
         //! bit 11 Mn or Mc, bits 12..16 Grapheme_Cluster_Break (index into `GCB_NAMES`),\n\
         //! bits 16..18 Indic_Conjunct_Break (index into `INCB_NAMES`).\n\
         //! Lookup: `VALUES[STAGE2[STAGE1[cp / {BLOCK}] * {BLOCK} + cp % {BLOCK}]]`.\n\n",
        VERSION.0, VERSION.1, VERSION.2
    ));
    out.push_str(&format!(
        "/// Unicode version of the tables.\n\
         #[allow(dead_code)] // documentation and tests\n\
         pub(crate) const UNICODE_VERSION: (u8, u8, u8) = ({}, {}, {});\n\n\
         /// Code points per stage-2 block.\n\
         pub(crate) const BLOCK: usize = {BLOCK};\n\n",
        VERSION.0, VERSION.1, VERSION.2
    ));
    let names = |list: &[&str]| -> String {
        list.iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str(&format!(
        "/// Line_Break value names, by index.\n\
         #[allow(dead_code)] // tests\n\
         pub(crate) const LB_NAMES: [&str; {}] = [{}];\n\n\
         /// Grapheme_Cluster_Break value names, by index.\n\
         #[allow(dead_code)] // tests\n\
         pub(crate) const GCB_NAMES: [&str; {}] = [{}];\n\n\
         /// Indic_Conjunct_Break value names, by index.\n\
         #[allow(dead_code)] // tests\n\
         pub(crate) const INCB_NAMES: [&str; {}] = [{}];\n\n",
        LB_NAMES.len(),
        names(&LB_NAMES),
        GCB_NAMES.len(),
        names(&GCB_NAMES),
        INCB_NAMES.len(),
        names(&INCB_NAMES)
    ));
    let hexes: Vec<String> = t.values.iter().map(|v| format!("0x{v:05X}")).collect();
    emit_array(
        &mut out,
        "VALUES",
        "u32",
        "Distinct property values.",
        &hexes,
        10,
    );
    emit_array(
        &mut out,
        "STAGE1",
        "u16",
        "Stage-2 block of each block of code points.",
        &t.stage1,
        16,
    );
    emit_array(
        &mut out,
        "STAGE2",
        "u8",
        "Index into `VALUES` of each code point of a block.",
        &t.stage2,
        16,
    );
    rustfmt(&out)
}

/// Test lines of a Unicode conformance file without comments, with a header naming the source.
fn test_copy(name: &str, bytes: &[u8], text: &str, expected_lines: usize) -> Result<String> {
    let url = format!(
        "https://www.unicode.org/Public/{}.{}.{}/ucd/auxiliary/{}",
        VERSION.0,
        VERSION.1,
        VERSION.2,
        name.rsplit('/').next().unwrap_or(name)
    );
    let mut out = String::new();
    out.push_str("# @generated by: cargo xtask gen linebreak\n");
    out.push_str(&format!("# source: {name} sha256={}\n", sha256_hex(bytes)));
    out.push_str(&format!("# url: {url}\n"));
    out.push_str(
        "# Do not edit by hand. Unicode License v3, see LICENSE in this directory.\n\
         # Every test line of the source file with its comment removed (ADR 0019).\n",
    );
    let mut kept = 0;
    for line in text.lines() {
        let body = line.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        out.push_str(body);
        out.push('\n');
        kept += 1;
    }
    if kept != expected_lines {
        return Err(format!(
            "{name}: {kept} test lines, expected {expected_lines}"
        ));
    }
    Ok(out)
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
