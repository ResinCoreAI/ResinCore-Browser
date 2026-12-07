//! Generator `entities` (phase-1 design §11.4, §6.3).
//!
//! Input: `crates/resincore-html/data/entities.json` (HTML Standard named character references).
//! Output: `crates/resincore-html/src/tokenizer/entities_generated.rs` with
//!
//! - `NAMES`: every name without the leading `&`, concatenated in byte order,
//! - `VALUES`: the replacement strings, concatenated (identical values share one copy),
//! - `ENTITIES`: one `(name_offset, value_offset, name_len, value_len)` record per name, sorted
//!   by name bytes so that the tokenizer can narrow a `[lo, hi)` range one character at a time,
//! - `FIRST`: `FIRST[b]..FIRST[b + 1]` is the range of names whose first byte is `b` (`b < 128`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{Generated, Output, header};
use crate::Result;

const SOURCE: &str = "crates/resincore-html/data/entities.json";
const OUTPUT: &str = "crates/resincore-html/src/tokenizer/entities_generated.rs";

/// Produce the generated files for `entities`.
pub fn generate(root: &Path) -> Result<Generated> {
    let bytes = std::fs::read(root.join(SOURCE)).map_err(|e| format!("{SOURCE}: {e}"))?;
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("{SOURCE}: {e}"))?;
    let obj = json
        .as_object()
        .ok_or_else(|| format!("{SOURCE}: top level is not an object"))?;

    // name (without '&') -> replacement string
    let mut entries: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    for (key, val) in obj {
        let name = key
            .strip_prefix('&')
            .ok_or_else(|| format!("{SOURCE}: key `{key}` does not start with '&'"))?;
        let body = name.strip_suffix(';').unwrap_or(name);
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(format!("{SOURCE}: unexpected characters in `{key}`"));
        }
        let cps = val
            .get("codepoints")
            .and_then(|c| c.as_array())
            .ok_or_else(|| format!("{SOURCE}: `{key}` has no codepoints"))?;
        if cps.is_empty() || cps.len() > 2 {
            return Err(format!("{SOURCE}: `{key}` has {} codepoints", cps.len()));
        }
        let mut value = String::new();
        for cp in cps {
            let c = cp
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .and_then(char::from_u32)
                .ok_or_else(|| format!("{SOURCE}: `{key}` has an invalid codepoint"))?;
            value.push(c);
        }
        let chars = val.get("characters").and_then(|c| c.as_str());
        if chars != Some(value.as_str()) {
            return Err(format!(
                "{SOURCE}: `{key}` characters do not match codepoints"
            ));
        }
        entries.insert(name.as_bytes().to_vec(), value);
    }
    // Every legacy name (without ';') must have a ';' twin with the same value.
    for (name, value) in &entries {
        if name.last() != Some(&b';') {
            let mut twin = name.clone();
            twin.push(b';');
            if entries.get(&twin) != Some(value) {
                return Err(format!(
                    "{SOURCE}: `&{}` has no matching `;` form",
                    String::from_utf8_lossy(name)
                ));
            }
        }
    }

    let mut names = String::new();
    let mut values = String::new();
    let mut value_offsets: BTreeMap<String, usize> = BTreeMap::new();
    let mut records = Vec::with_capacity(entries.len());
    let mut longest = 0usize;
    for (name, value) in &entries {
        let name_off = names.len();
        names.push_str(std::str::from_utf8(name).map_err(|e| e.to_string())?);
        let value_off = *value_offsets.entry(value.clone()).or_insert_with(|| {
            let off = values.len();
            values.push_str(value);
            off
        });
        longest = longest.max(name.len());
        records.push((name_off, value_off, name.len(), value.len()));
    }
    if names.len() > usize::from(u16::MAX) || values.len() > usize::from(u16::MAX) {
        return Err("entity tables exceed u16 offsets".into());
    }
    if longest > usize::from(u8::MAX) {
        return Err("entity name too long".into());
    }

    // FIRST[b] = index of the first name whose first byte is >= b.
    let mut first = [0usize; 129];
    for (b, slot) in first.iter_mut().enumerate() {
        *slot = entries.keys().take_while(|n| usize::from(n[0]) < b).count();
    }

    let mut out = header("entities", &[(SOURCE, &bytes)]);
    out.push_str("//! Named character reference table (HTML Standard §13.5), sorted by name.\n\n");
    let _ = writeln!(out, "/// Number of names in the table.");
    let _ = writeln!(out, "pub(crate) const COUNT: usize = {};", records.len());
    let _ = writeln!(
        out,
        "/// Length in bytes of the longest name (without the leading `&`)."
    );
    let _ = writeln!(out, "pub(crate) const LONGEST_NAME: usize = {longest};\n");

    out.push_str("/// All names without the leading `&`, concatenated in table order.\n");
    out.push_str("#[rustfmt::skip]\npub(crate) static NAMES: &str = \"\\\n");
    let mut line = 0;
    for ch in names.chars() {
        out.push(ch);
        line += 1;
        if line == 96 {
            out.push_str("\\\n");
            line = 0;
        }
    }
    out.push_str("\";\n\n");

    out.push_str("/// Replacement strings, concatenated; identical values share one copy.\n");
    out.push_str("#[rustfmt::skip]\npub(crate) static VALUES: &str = \"\\\n");
    let mut line = 0;
    for ch in values.chars() {
        let _ = write!(out, "\\u{{{:x}}}", u32::from(ch));
        line += 1;
        if line == 12 {
            out.push_str("\\\n");
            line = 0;
        }
    }
    out.push_str("\";\n\n");

    out.push_str(
        "/// `(name_offset, value_offset, name_len, value_len)` per name, in byte order of the name.\n",
    );
    let _ = writeln!(
        out,
        "#[rustfmt::skip]\npub(crate) static ENTITIES: [(u16, u16, u8, u8); COUNT] = ["
    );
    for (n, v, nl, vl) in &records {
        let _ = writeln!(out, "    ({n}, {v}, {nl}, {vl}),");
    }
    out.push_str("];\n\n");

    out.push_str(
        "/// `FIRST[b]..FIRST[b + 1]` is the range of names whose first byte is `b` (`b < 128`).\n",
    );
    out.push_str("#[rustfmt::skip]\npub(crate) static FIRST: [u16; 129] = [\n");
    for row in first.chunks(16) {
        out.push_str("   ");
        for v in row {
            let _ = write!(out, " {v},");
        }
        out.push('\n');
    }
    out.push_str("];\n");

    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(OUTPUT),
        contents: out,
    }]))
}
