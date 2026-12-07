//! Generator `encoding` (phase-1 design §11.3, §11.4).
//!
//! Reads the vendored Encoding Standard data in `crates/resincore-encoding/data/` and writes
//! `crates/resincore-encoding/src/generated.rs`:
//!
//! - one `[u16; 128]` table per single-byte index (bytes 0x80..=0xFF; `0xFFFF` = no mapping),
//! - `LABELS`: every label from `encodings.json`, sorted by bytes for binary search,
//! - `MAX_LABEL_LEN`: the longest label, so lookups can reject long input early.
//!
//! Items carry `#[rustfmt::skip]` so the hand-chosen layout passes `cargo fmt --check`.

use std::fmt::Write as _;
use std::path::Path;

use super::{Generated, Output, header};
use crate::Result;

const DATA_DIR: &str = "crates/resincore-encoding/data";
const OUT: &str = "crates/resincore-encoding/src/generated.rs";

/// Heading of the single-byte group in `encodings.json`.
const SINGLE_BYTE_HEADING: &str = "Legacy single-byte encodings";

/// Produce the generated files for `encoding`.
pub fn generate(root: &Path) -> Result<Generated> {
    let data = root.join(DATA_DIR);
    let read = |name: &str| -> Result<Vec<u8>> {
        std::fs::read(data.join(name)).map_err(|e| format!("{DATA_DIR}/{name}: {e}"))
    };

    let json_bytes = read("encodings.json")?;
    let json: serde_json::Value =
        serde_json::from_slice(&json_bytes).map_err(|e| format!("encodings.json: {e}"))?;

    // (canonical name, labels) for every encoding, and the single-byte names in file order.
    let mut encodings: Vec<(String, Vec<String>)> = Vec::new();
    let mut single_byte: Vec<String> = Vec::new();
    for group in json
        .as_array()
        .ok_or("encodings.json: top level is not an array")?
    {
        let heading = group["heading"]
            .as_str()
            .ok_or("encodings.json: group without heading")?;
        for enc in group["encodings"]
            .as_array()
            .ok_or("encodings.json: group without encodings")?
        {
            let name = enc["name"]
                .as_str()
                .ok_or("encodings.json: encoding without name")?
                .to_string();
            let labels = enc["labels"]
                .as_array()
                .ok_or("encodings.json: encoding without labels")?
                .iter()
                .map(|l| l.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
                .ok_or("encodings.json: non-string label")?;
            if heading == SINGLE_BYTE_HEADING {
                single_byte.push(name.clone());
            }
            encodings.push((name, labels));
        }
    }
    if single_byte.len() != 28 {
        return Err(format!(
            "encodings.json: expected 28 single-byte encodings, found {}",
            single_byte.len()
        ));
    }

    // Index files: ISO-8859-8-I shares the ISO-8859-8 index.
    let mut index_files: Vec<String> = Vec::new();
    for name in &single_byte {
        let file = index_file_for(name);
        if !index_files.contains(&file) {
            index_files.push(file);
        }
    }
    index_files.sort();

    let mut sources: Vec<(String, Vec<u8>)> = vec![("encodings.json".into(), json_bytes)];
    let mut out = String::new();
    let mut tables = String::new();
    for file in &index_files {
        let bytes = read(file)?;
        let table = parse_index(file, &bytes)?;
        let ident = table_ident(file);
        let _ = writeln!(
            tables,
            "/// Bytes 0x80..=0xFF of `{file}` (`0xFFFF` = no mapping).\n#[rustfmt::skip]\npub(crate) static {ident}: [u16; 128] = ["
        );
        for row in table.chunks(8) {
            let cells: Vec<String> = row.iter().map(|v| format!("0x{v:04X},")).collect();
            let _ = writeln!(tables, "    {}", cells.join(" "));
        }
        tables.push_str("];\n\n");
        sources.push((file.clone(), bytes));
    }

    // Label table, sorted by bytes.
    let mut labels: Vec<(String, String)> = Vec::new();
    for (name, ls) in &encodings {
        for l in ls {
            if l.bytes()
                .any(|b| b.is_ascii_uppercase() || !b.is_ascii_graphic())
            {
                return Err(format!("label {l:?} is not lowercase printable ASCII"));
            }
            labels.push((l.clone(), name.clone()));
        }
    }
    labels.sort();
    for pair in labels.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(format!("duplicate label {:?}", pair[0].0));
        }
    }
    let max_len = labels.iter().map(|(l, _)| l.len()).max().unwrap_or(0);

    let srcs: Vec<(String, &[u8])> = sources
        .iter()
        .map(|(f, b)| (format!("{DATA_DIR}/{f}"), b.as_slice()))
        .collect();
    let src_refs: Vec<(&str, &[u8])> = srcs.iter().map(|(f, b)| (f.as_str(), *b)).collect();
    out.push_str(&header("encoding", &src_refs));
    out.push_str(&tables);
    let _ = writeln!(
        out,
        "/// Length in bytes of the longest label.\npub(crate) const MAX_LABEL_LEN: usize = {max_len};\n"
    );
    let _ = writeln!(
        out,
        "/// Every label of the Encoding Standard, sorted by bytes, with its encoding.\n#[rustfmt::skip]\npub(crate) static LABELS: [(&str, &crate::Encoding); {}] = [",
        labels.len()
    );
    for (label, name) in &labels {
        let _ = writeln!(out, "    ({label:?}, &crate::{}),", static_ident(name));
    }
    out.push_str("];\n\n");
    let _ = writeln!(
        out,
        "/// Every encoding of the Encoding Standard, in `encodings.json` order.\n#[rustfmt::skip]\npub(crate) static ALL: [&crate::Encoding; {}] = [",
        encodings.len()
    );
    for (name, _) in &encodings {
        let _ = writeln!(out, "    &crate::{},", static_ident(name));
    }
    out.push_str("];\n");

    Ok(Generated::Files(vec![Output {
        path: OUT.into(),
        contents: out,
    }]))
}

/// Index file name for a single-byte encoding name.
fn index_file_for(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let base = if lower == "iso-8859-8-i" {
        "iso-8859-8"
    } else {
        &lower
    };
    format!("index-{base}.txt")
}

/// Rust identifier of the table generated from an index file.
fn table_ident(file: &str) -> String {
    let base = file
        .trim_start_matches("index-")
        .trim_end_matches(".txt")
        .to_ascii_uppercase()
        .replace('-', "_");
    format!("INDEX_{base}")
}

/// Rust identifier of the `Encoding` static for a canonical name (`crates/resincore-encoding`).
fn static_ident(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// Parse an `index-*.txt` file into the 128 code points for bytes 0x80..=0xFF.
fn parse_index(file: &str, bytes: &[u8]) -> Result<[u16; 128]> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{file}: {e}"))?;
    let mut table = [0xFFFFu16; 128];
    let mut seen = [false; 128];
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let err = || format!("{file}:{}: malformed line", n + 1);
        let pointer: usize = fields
            .next()
            .and_then(|p| p.trim().parse().ok())
            .ok_or_else(err)?;
        let cp = fields
            .next()
            .and_then(|c| c.trim().strip_prefix("0x"))
            .and_then(|c| u32::from_str_radix(c, 16).ok())
            .ok_or_else(err)?;
        if pointer >= 128 {
            return Err(format!("{file}:{}: pointer {pointer} out of range", n + 1));
        }
        if seen[pointer] {
            return Err(format!("{file}:{}: duplicate pointer {pointer}", n + 1));
        }
        // Every single-byte index stays in the BMP; 0xFFFF is reserved for "no mapping".
        if cp >= 0xFFFF || (0xD800..=0xDFFF).contains(&cp) {
            return Err(format!(
                "{file}:{}: code point {cp:#X} is not a BMP scalar value",
                n + 1
            ));
        }
        seen[pointer] = true;
        table[pointer] = cp as u16;
    }
    Ok(table)
}
