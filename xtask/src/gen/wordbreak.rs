//! Generator `wordbreak` (phase-3 design §8, WP-IX): the Word_Break property for UAX #29 word
//! boundaries in `resincore-text` (double-click selection), plus the offline copy of the Unicode
//! conformance test.
//!
//! Inputs (Unicode 18.0.0, locked in `xtask/data-sources.lock`, fetched by
//! `cargo xtask fetch-data`):
//!
//! - `WordBreakProperty.txt`: Word_Break; everything unlisted takes its `@missing` value,
//!   Other. Extended_Pictographic (rule WB3c) comes from the `linebreak` table at run time.
//! - `WordBreakTest.txt`: the conformance test.
//!
//! Outputs:
//!
//! - `crates/resincore-text/src/segment/word/table.rs`: a two-stage lookup table. `STAGE1` maps
//!   each block of 64 code points to a block of `STAGE2`, whose entries are Word_Break values
//!   (index into `WB_NAMES`, mirrored by `resincore-text`'s `Wb` enum). Every code point is
//!   decoded again here and compared with the parsed data before anything is written.
//! - `crates/resincore-text/tests/data/unicode/WordBreakTest.txt`: every test line of the
//!   Unicode file with the comments removed, for `cargo test` without the cache (ADR 0019).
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
const WORD_BREAK: &str = "unicode-18.0.0/ucd/auxiliary/WordBreakProperty.txt";
const WB_TEST: &str = "unicode-18.0.0/ucd/auxiliary/WordBreakTest.txt";

const TABLE_PATH: &str = "crates/resincore-text/src/segment/word/table.rs";
const WB_TEST_PATH: &str = "crates/resincore-text/tests/data/unicode/WordBreakTest.txt";

/// Test lines in `WordBreakTest.txt` 18.0.0.
const WB_TEST_LINES: usize = 1944;

const N: usize = 0x11_0000;
/// Code points per `STAGE2` block.
const BLOCK: usize = 128;
/// Size budget of the two arrays together, in bytes.
const BUDGET: usize = 36 * 1024;

/// Word_Break values in the order of `resincore-text`'s `Wb` enum.
pub const WB_NAMES: [&str; 19] = [
    "Other",
    "CR",
    "LF",
    "Newline",
    "Extend",
    "ZWJ",
    "Regional_Indicator",
    "Format",
    "Katakana",
    "Hebrew_Letter",
    "ALetter",
    "Single_Quote",
    "Double_Quote",
    "MidNumLet",
    "MidLetter",
    "MidNum",
    "Numeric",
    "ExtendNumLet",
    "WSegSpace",
];

/// Produce the generated files for `wordbreak`.
pub fn generate(root: &Path) -> Result<Generated> {
    let mut inputs: BTreeMap<&str, Vec<u8>> = BTreeMap::new();
    for name in [WORD_BREAK, WB_TEST] {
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

    let values = parse_word_break(text(WORD_BREAK)?)?;
    let tables = build_tables(&values)?;
    tables.verify(&values)?;
    spot_check(&tables)?;
    let size = tables.size();
    eprintln!(
        "gen wordbreak: {} stage-1 entries, {} stage-2 entries, {size} bytes",
        tables.stage1.len(),
        tables.stage2.len()
    );
    if size > BUDGET {
        return Err(format!(
            "wordbreak tables are {size} bytes, over the {BUDGET} byte budget"
        ));
    }
    let table_rs = emit_tables(&tables, &[(WORD_BREAK, inputs[WORD_BREAK].as_slice())])?;
    let wb_test = test_copy(WB_TEST, &inputs[WB_TEST], text(WB_TEST)?, WB_TEST_LINES)?;
    Ok(Generated::Files(vec![
        Output {
            path: PathBuf::from(TABLE_PATH),
            contents: table_rs,
        },
        Output {
            path: PathBuf::from(WB_TEST_PATH),
            contents: wb_test,
        },
    ]))
}

/// Without the cache: the hashes recorded in the committed files must match the lock.
fn offline_check(root: &Path) -> Result<Generated> {
    let lock = data::lock(root)?;
    for (path, name) in [(TABLE_PATH, WORD_BREAK), (WB_TEST_PATH, WB_TEST)] {
        let text = std::fs::read_to_string(root.join(path)).map_err(|e| {
            format!("{path}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen wordbreak`)")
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
        let src = lock
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| format!("`{name}` is not listed in {}", data::LOCK_FILE))?;
        if recorded.get(name) != Some(&src.sha256.as_str()) {
            return Err(format!(
                "{path}: source hash of {name} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen wordbreak`)",
                data::LOCK_FILE
            ));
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

fn wb_index(name: &str) -> Result<u8> {
    WB_NAMES
        .iter()
        .position(|n| *n == name)
        .map(|i| i as u8)
        .ok_or_else(|| format!("{WORD_BREAK}: unknown Word_Break value `{name}`"))
}

fn parse_word_break(text: &str) -> Result<Vec<u8>> {
    let mut out = vec![0u8; N];
    let mut missing = 0;
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("# @missing:") else {
            continue;
        };
        let f: Vec<&str> = rest.split(';').map(str::trim).collect();
        let [r, v] = f[..] else {
            return Err(format!("{WORD_BREAK}: bad @missing line"));
        };
        let (a, b) = range(r)?;
        out[a as usize..=b as usize].fill(wb_index(v)?);
        missing += 1;
    }
    if missing == 0 {
        return Err(format!("{WORD_BREAK}: no @missing line"));
    }
    let mut seen = 0;
    for l in text.lines() {
        let body = l.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        let f: Vec<&str> = body.split(';').map(str::trim).collect();
        let [r, v] = f[..] else {
            return Err(format!("{WORD_BREAK}: expected 2 fields"));
        };
        let (a, b) = range(r)?;
        out[a as usize..=b as usize].fill(wb_index(v)?);
        seen += 1;
    }
    if seen == 0 {
        return Err(format!("{WORD_BREAK}: no data lines"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

struct Tables {
    stage1: Vec<u8>,
    stage2: Vec<u8>,
}

impl Tables {
    fn lookup(&self, cp: u32) -> u8 {
        let block = self.stage1[cp as usize / BLOCK] as usize;
        self.stage2[block * BLOCK + cp as usize % BLOCK]
    }

    fn size(&self) -> usize {
        self.stage1.len() + self.stage2.len()
    }

    fn verify(&self, values: &[u8]) -> Result<()> {
        for (cp, &v) in values.iter().enumerate() {
            let got = self.lookup(cp as u32);
            if got != v {
                return Err(format!(
                    "wordbreak table: U+{cp:04X} decodes to {got}, data says {v}"
                ));
            }
        }
        Ok(())
    }
}

fn build_tables(values: &[u8]) -> Result<Tables> {
    let mut blocks: HashMap<Vec<u8>, u8> = HashMap::new();
    let mut stage1 = Vec::with_capacity(N / BLOCK);
    let mut stage2: Vec<u8> = Vec::new();
    for chunk in values.chunks(BLOCK) {
        let next = (stage2.len() / BLOCK) as u8;
        let id = *blocks.entry(chunk.to_vec()).or_insert_with(|| {
            stage2.extend_from_slice(chunk);
            next
        });
        stage1.push(id);
    }
    if stage2.len() / BLOCK > usize::from(u8::MAX) + 1 {
        return Err("too many stage-2 blocks".into());
    }
    Ok(Tables { stage1, stage2 })
}

/// Known values, so a parsing mistake cannot pass `verify` unnoticed.
fn spot_check(t: &Tables) -> Result<()> {
    let cases: &[(u32, &str)] = &[
        (0x0041, "ALetter"),
        (0x0030, "Numeric"),
        (0x0020, "WSegSpace"),
        (0x000D, "CR"),
        (0x000A, "LF"),
        (0x000B, "Newline"),
        (0x0027, "Single_Quote"),
        (0x0022, "Double_Quote"),
        (0x002E, "MidNumLet"),
        (0x003A, "MidLetter"),
        (0x002C, "MidNum"),
        (0x005F, "ExtendNumLet"),
        (0x05D0, "Hebrew_Letter"),
        (0x30A2, "Katakana"),
        (0x200D, "ZWJ"),
        (0x00AD, "Format"),
        (0x0308, "Extend"),
        (0x1F1E6, "Regional_Indicator"),
        (0x0E01, "Other"),
        (0x0E31, "Extend"),
        (0x0E50, "Numeric"),
        (0x4E00, "Other"),
        (0x10FFFF, "Other"),
    ];
    for &(cp, want) in cases {
        let got = WB_NAMES[t.lookup(cp) as usize];
        if got != want {
            return Err(format!("U+{cp:04X}: Word_Break {got} expected {want}"));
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
    let mut out = header("wordbreak", sources);
    out.push_str(&format!(
        "//! Unicode {}.{}.{} Word_Break property for UAX #29 word boundaries (phase-3 design §8).\n\
         //!\n\
         //! A value is a Word_Break index into `WB_NAMES`.\n\
         //! Lookup: `STAGE2[STAGE1[cp / {BLOCK}] * {BLOCK} + cp % {BLOCK}]`.\n\n",
        VERSION.0, VERSION.1, VERSION.2
    ));
    let names = WB_NAMES
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!(
        "/// Unicode version of the table.\n\
         #[allow(dead_code)] // documentation and tests\n\
         pub(crate) const UNICODE_VERSION: (u8, u8, u8) = ({}, {}, {});\n\n\
         /// Code points per stage-2 block.\n\
         pub(crate) const BLOCK: usize = {BLOCK};\n\n\
         /// Word_Break value names, by index.\n\
         #[allow(dead_code)] // tests\n\
         pub(crate) const WB_NAMES: [&str; {}] = [{names}];\n\n",
        VERSION.0,
        VERSION.1,
        VERSION.2,
        WB_NAMES.len()
    ));
    emit_array(
        &mut out,
        "STAGE1",
        "u8",
        "Stage-2 block of each block of code points.",
        &t.stage1,
        16,
    );
    emit_array(
        &mut out,
        "STAGE2",
        "u8",
        "Word_Break value of each code point of a block.",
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
    out.push_str("# @generated by: cargo xtask gen wordbreak\n");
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
