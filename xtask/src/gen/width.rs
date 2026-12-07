//! Generator `width` (phase-1 design §9.3, §11.4): terminal column widths for `resincore-dump`.
//!
//! Inputs are the Unicode files locked in `xtask/data-sources.lock` and fetched into
//! `target/data-cache/` by `cargo xtask fetch-data`:
//!
//! - `UnicodeData.txt`: General_Category. `Mn`, `Me` and `Cf` are 0 columns (Thai vowels
//!   above and below and the tone marks are `Mn`).
//! - `EastAsianWidth.txt`: `W` and `F` are 2 columns. Code points the file does not list take
//!   its `@missing` value.
//! - Everything else is 1 column.
//!
//! Output: `crates/resincore-dump/src/width_table.rs`, one sorted static array of
//! `start << 2 | width`, one entry per maximal run of equal widths, searched with binary
//! search. The table is decoded again here and compared with the data for every code point
//! before anything is written.
//!
//! Without the cache, `--check` verifies that the `source:` hashes recorded in the committed
//! file match the lock file and reports SKIPPED.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Generated, Output, header};
use crate::Result;
use crate::data;

const VERSION: (u8, u8, u8) = (18, 0, 0);
const UNICODE_DATA: &str = "unicode-18.0.0/ucd/UnicodeData.txt";
const EAST_ASIAN_WIDTH: &str = "unicode-18.0.0/ucd/EastAsianWidth.txt";
const TABLE_PATH: &str = "crates/resincore-dump/src/width_table.rs";

const N: usize = 0x11_0000;
/// Bits of a table entry that hold the width.
const SHIFT: u32 = 2;
/// Table size budget in bytes.
const BUDGET: usize = 16 * 1024;

/// Produce the generated files for `width`.
pub fn generate(root: &Path) -> Result<Generated> {
    let mut inputs = BTreeMap::new();
    for name in [UNICODE_DATA, EAST_ASIAN_WIDTH] {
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
    let zero = parse_zero_width(text(UNICODE_DATA)?)?;
    let wide = parse_wide(text(EAST_ASIAN_WIDTH)?)?;
    let widths: Vec<u32> = (0..N)
        .map(|cp| {
            if zero[cp] {
                0
            } else if wide[cp] {
                2
            } else {
                1
            }
        })
        .collect();
    let table = ranges(&widths);
    verify(&table, &widths)?;
    spot_check(&table)?;

    let size = table.len() * 4;
    eprintln!(
        "gen width: WIDTH_RANGES: {} entries, {size} bytes",
        table.len()
    );
    if size > BUDGET {
        return Err(format!(
            "width table is {size} bytes, over the {BUDGET} byte budget"
        ));
    }

    let mut out = header(
        "width",
        &[
            (UNICODE_DATA, &inputs[UNICODE_DATA]),
            (EAST_ASIAN_WIDTH, &inputs[EAST_ASIAN_WIDTH]),
        ],
    );
    out.push_str(&format!(
        "//! Unicode {}.{}.{} terminal column widths (phase-1 design §9.3).\n\
         //!\n\
         //! Width 0: General_Category `Mn`, `Me`, `Cf`. Width 2: East_Asian_Width `W`, `F`.\n\
         //! Width 1: everything else.\n\n\
         /// Unicode version of the table.\n\
         #[allow(dead_code)] // documentation and tests\n\
         pub(crate) const UNICODE_VERSION: (u8, u8, u8) = ({}, {}, {});\n\n\
         /// Range table, sorted: `start << 2 | width`, one entry per maximal run of code\n\
         /// points with equal width; the first entry starts at U+0000.\n\
         pub(crate) static WIDTH_RANGES: [u32; {}] = [\n",
        VERSION.0,
        VERSION.1,
        VERSION.2,
        VERSION.0,
        VERSION.1,
        VERSION.2,
        table.len()
    ));
    for v in &table {
        out.push_str(&format!("    0x{v:08X},\n"));
    }
    out.push_str("];\n");

    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(TABLE_PATH),
        contents: rustfmt(&out)?,
    }]))
}

/// Without the cache: the hashes recorded in the committed file must match the lock.
fn offline_check(root: &Path) -> Result<Generated> {
    let lock = data::lock(root)?;
    let text = std::fs::read_to_string(root.join(TABLE_PATH)).map_err(|e| {
        format!("{TABLE_PATH}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen width`)")
    })?;
    let recorded: BTreeMap<&str, &str> = text
        .lines()
        .take_while(|l| l.starts_with("//"))
        .filter_map(|l| {
            let rest = l.split_once("source: ")?.1;
            let (name, hash) = rest.split_once(" sha256=")?;
            Some((name, hash))
        })
        .collect();
    for name in [UNICODE_DATA, EAST_ASIAN_WIDTH] {
        let src = lock
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| format!("`{name}` is not listed in {}", data::LOCK_FILE))?;
        if recorded.get(name) != Some(&src.sha256.as_str()) {
            return Err(format!(
                "{TABLE_PATH}: source hash of {name} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen width`)",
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

/// Data lines of a UCD file: fields split on `;`, comments removed.
fn data_lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter_map(|l| {
        let l = l.split('#').next().unwrap_or("").trim();
        (!l.is_empty()).then(|| l.split(';').map(str::trim).collect())
    })
}

/// General_Category `Mn`, `Me` or `Cf`, from `UnicodeData.txt` (unlisted code points are `Cn`).
fn parse_zero_width(text: &str) -> Result<Vec<bool>> {
    let mut zero = vec![false; N];
    let mut range_start: Option<(u32, String)> = None;
    for f in data_lines(text) {
        if f.len() < 3 {
            return Err(format!("{UNICODE_DATA}: short line"));
        }
        let cp = hex(f[0])?;
        let gc = f[2];
        let is_zero = matches!(gc, "Mn" | "Me" | "Cf");
        if f[1].ends_with(", First>") {
            range_start = Some((cp, gc.to_owned()));
            continue;
        }
        if f[1].ends_with(", Last>") {
            let (start, start_gc) = range_start
                .take()
                .ok_or_else(|| format!("{UNICODE_DATA}: range end {cp:04X} without start"))?;
            if start_gc != gc || start > cp {
                return Err(format!("{UNICODE_DATA}: bad range {start:04X}..{cp:04X}"));
            }
            for c in start..=cp {
                zero[c as usize] = is_zero;
            }
            continue;
        }
        zero[cp as usize] = is_zero;
    }
    if range_start.is_some() {
        return Err(format!("{UNICODE_DATA}: unterminated range"));
    }
    Ok(zero)
}

/// East_Asian_Width `W` or `F`, with the file's `@missing` defaults for unlisted code points.
fn parse_wide(text: &str) -> Result<Vec<bool>> {
    let value = |v: &str| -> Result<bool> {
        match v {
            "W" | "F" => Ok(true),
            "A" | "H" | "N" | "Na" => Ok(false),
            other => Err(format!("{EAST_ASIAN_WIDTH}: unknown value `{other}`")),
        }
    };
    let mut wide = vec![false; N];
    let mut missing = 0;
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("# @missing:") else {
            continue;
        };
        let f: Vec<&str> = rest.split(';').map(str::trim).collect();
        let [r, v] = f[..] else {
            return Err(format!("{EAST_ASIAN_WIDTH}: bad @missing line"));
        };
        let (a, b) = range(r)?;
        let w = value(v)?;
        for cp in a..=b {
            wide[cp as usize] = w;
        }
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
        let w = value(v)?;
        for cp in a..=b {
            wide[cp as usize] = w;
        }
    }
    Ok(wide)
}

/// One entry per maximal run of equal values: `start << SHIFT | value`.
fn ranges(values: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut prev = None;
    for (cp, &v) in values.iter().enumerate() {
        if prev != Some(v) {
            out.push(((cp as u32) << SHIFT) | v);
            prev = Some(v);
        }
    }
    out
}

/// Same lookup as `resincore-dump`'s `display_width`.
fn lookup(table: &[u32], cp: u32) -> u32 {
    let key = (cp << SHIFT) | ((1 << SHIFT) - 1);
    let i = table.partition_point(|&e| e <= key);
    table
        .get(i.wrapping_sub(1))
        .map_or(1, |e| e & ((1 << SHIFT) - 1))
}

fn verify(table: &[u32], widths: &[u32]) -> Result<()> {
    if table.first().map(|e| e >> SHIFT) != Some(0) {
        return Err("width table does not start at U+0000".into());
    }
    for (cp, &w) in widths.iter().enumerate() {
        let got = lookup(table, cp as u32);
        if got != w {
            return Err(format!(
                "width table: U+{cp:04X} decodes to {got}, data says {w}"
            ));
        }
    }
    Ok(())
}

/// Known values, so a parsing mistake cannot pass `verify` unnoticed.
fn spot_check(table: &[u32]) -> Result<()> {
    let cases: &[(u32, u32)] = &[
        (0x41, 1),    // A
        (0xA0, 1),    // NO-BREAK SPACE
        (0xAD, 0),    // SOFT HYPHEN (Cf)
        (0x0301, 0),  // COMBINING ACUTE ACCENT (Mn)
        (0x0488, 0),  // COMBINING CYRILLIC HUNDRED THOUSANDS SIGN (Me)
        (0x0E01, 1),  // THAI CHARACTER KO KAI
        (0x0E31, 0),  // THAI CHARACTER MAI HAN-AKAT
        (0x0E33, 1),  // THAI CHARACTER SARA AM
        (0x0E34, 0),  // THAI CHARACTER SARA I
        (0x0E3A, 0),  // THAI CHARACTER PHINTHU
        (0x0E47, 0),  // THAI CHARACTER MAITAIKHU
        (0x0E48, 0),  // THAI CHARACTER MAI EK
        (0x0E4E, 0),  // THAI CHARACTER YAMAKKAN
        (0x200B, 0),  // ZERO WIDTH SPACE (Cf)
        (0x3042, 2),  // HIRAGANA LETTER A
        (0x302A, 0),  // IDEOGRAPHIC LEVEL TONE MARK (Mn, EAW W)
        (0x4E00, 2),  // CJK UNIFIED IDEOGRAPH-4E00
        (0xAC00, 2),  // HANGUL SYLLABLE GA
        (0xFF21, 2),  // FULLWIDTH LATIN CAPITAL LETTER A
        (0xFF61, 1),  // HALFWIDTH IDEOGRAPHIC FULL STOP
        (0x1F600, 2), // GRINNING FACE
        (0x2FFFD, 2), // Plane 2 default W
        (0xE0001, 0), // LANGUAGE TAG (Cf)
        (0x10FFFF, 1),
    ];
    for &(cp, want) in cases {
        let got = lookup(table, cp);
        if got != want {
            return Err(format!("width table: U+{cp:04X} is {got}, expected {want}"));
        }
    }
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
