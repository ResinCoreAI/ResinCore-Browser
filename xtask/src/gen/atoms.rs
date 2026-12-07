//! Generator `atoms` (phase-1 design §4.1, §11.4).
//!
//! Reads `crates/resincore-common/data/atoms.txt` and writes
//! `crates/resincore-common/src/atom/generated.rs`: the string table, a two-level displacement
//! perfect hash (`DISP`, `SLOTS`) built with `resincore_common::hash` (the same functions the
//! runtime uses), and `pub mod atoms` with one constant per atom.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use resincore_common::hash::{displace, hash_bytes};

use super::{Generated, Output, header};
use crate::Result;

const SOURCE: &str = "crates/resincore-common/data/atoms.txt";
const TARGET: &str = "crates/resincore-common/src/atom/generated.rs";
/// Marks an empty perfect-hash slot (never a valid index: the table holds < 65,535 atoms).
const EMPTY_SLOT: u16 = u16::MAX;

/// Produce the generated files for `atoms`.
pub fn generate(root: &Path) -> Result<Generated> {
    let bytes = std::fs::read(root.join(SOURCE)).map_err(|e| format!("{SOURCE}: {e}"))?;
    let text = String::from_utf8(bytes.clone()).map_err(|e| format!("{SOURCE}: {e}"))?;
    let entries = parse(&text)?;
    let mut strings: Vec<&str> = vec![""];
    strings.extend(entries.iter().map(|(s, _)| s.as_str()));
    let table = build_perfect_hash(&strings)?;
    let contents = emit(
        &header("atoms", &[(SOURCE, &bytes)]),
        &entries,
        &strings,
        &table,
    );
    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(TARGET),
        contents,
    }]))
}

/// `(string, constant name)` per line of `atoms.txt`, in file order.
fn parse(text: &str) -> Result<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let mut strings = HashSet::new();
    let mut consts = HashSet::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let s = parts.next().unwrap_or_default().to_string();
        let name = match parts.next() {
            Some(c) => c.to_string(),
            None => default_const(&s),
        };
        if parts.next().is_some() {
            return Err(format!(
                "{SOURCE}:{}: expected `string [CONST_NAME]`",
                n + 1
            ));
        }
        if !valid_const(&name) {
            return Err(format!(
                "{SOURCE}:{}: invalid constant name `{name}`",
                n + 1
            ));
        }
        if name == "EMPTY" {
            return Err(format!("{SOURCE}:{}: `EMPTY` is reserved", n + 1));
        }
        if !strings.insert(s.clone()) {
            return Err(format!("{SOURCE}:{}: duplicate atom `{s}`", n + 1));
        }
        if !consts.insert(name.clone()) {
            return Err(format!(
                "{SOURCE}:{}: constant `{name}` already used (atoms that differ only by case need an explicit name)",
                n + 1
            ));
        }
        entries.push((s, name));
    }
    if entries.len() + 1 >= usize::from(EMPTY_SLOT) {
        return Err(format!("{SOURCE}: too many atoms ({})", entries.len()));
    }
    Ok(entries)
}

fn default_const(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn valid_const(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('A'..='Z' | '_'))
        && chars.all(|c| matches!(c, 'A'..='Z' | '0'..='9' | '_'))
        && name != "_"
}

struct Table {
    seed: u32,
    disp: Vec<u16>,
    slots: Vec<u16>,
}

/// Hash-and-displace: bucket = `h & (B-1)`, slot = `displace(h, d[bucket]) & (M-1)`.
fn build_perfect_hash(strings: &[&str]) -> Result<Table> {
    let n = strings.len();
    let m = n.next_power_of_two().max(2);
    let b = n.div_ceil(4).next_power_of_two().max(1);
    'seed: for seed in 0u32..10_000 {
        let hashes: Vec<u32> = strings
            .iter()
            .map(|s| hash_bytes(seed, s.as_bytes()))
            .collect();
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); b];
        for (i, h) in hashes.iter().enumerate() {
            buckets[(*h as usize) & (b - 1)].push(i);
        }
        let mut order: Vec<usize> = (0..b).collect();
        order.sort_by_key(|&k| (std::cmp::Reverse(buckets[k].len()), k));
        let mut slots = vec![EMPTY_SLOT; m];
        let mut disp = vec![0u16; b];
        for &k in &order {
            let keys = &buckets[k];
            if keys.is_empty() {
                continue;
            }
            let mut placed = false;
            'd: for d in 0..=u16::MAX {
                let mut taken: Vec<usize> = Vec::with_capacity(keys.len());
                for &i in keys {
                    let s = (displace(hashes[i], d) as usize) & (m - 1);
                    if slots[s] != EMPTY_SLOT || taken.contains(&s) {
                        continue 'd;
                    }
                    taken.push(s);
                }
                for (&i, &s) in keys.iter().zip(&taken) {
                    slots[s] = i as u16;
                }
                disp[k] = d;
                placed = true;
                break;
            }
            if !placed {
                continue 'seed;
            }
        }
        return Ok(Table { seed, disp, slots });
    }
    Err("could not build a perfect hash for atoms.txt".into())
}

fn emit_u16_array(out: &mut String, name: &str, doc: &str, values: &[u16]) {
    let _ = writeln!(out, "/// {doc}");
    out.push_str("#[rustfmt::skip]\n");
    let _ = writeln!(out, "pub(super) static {name}: [u16; {}] = [", values.len());
    for chunk in values.chunks(14) {
        out.push_str("   ");
        for v in chunk {
            let _ = write!(out, " {v},");
        }
        out.push('\n');
    }
    out.push_str("];\n\n");
}

fn emit(header: &str, entries: &[(String, String)], strings: &[&str], t: &Table) -> String {
    let mut out = String::from(header);
    out.push_str(
        "//! Static atom tables generated from `data/atoms.txt` (phase-1 design §4.1).\n\n",
    );
    let _ = writeln!(out, "/// Seed of the first-level hash.");
    let _ = writeln!(out, "pub(super) const SEED: u32 = {};\n", t.seed);
    out.push_str("/// Atom strings; the index is the atom number.\n");
    out.push_str("#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub(super) static STRINGS: [&str; {}] = [",
        strings.len()
    );
    for s in strings {
        let _ = writeln!(out, "    {s:?},");
    }
    out.push_str("];\n\n");
    emit_u16_array(
        &mut out,
        "DISP",
        "Displacement per first-level bucket.",
        &t.disp,
    );
    emit_u16_array(
        &mut out,
        "SLOTS",
        "Atom index per slot (`u16::MAX` = empty).",
        &t.slots,
    );
    out.push_str("/// One constant per static atom, usable in `match` patterns.\n");
    out.push_str("pub mod atoms {\n    use crate::atom::Atom;\n");
    for (i, (s, name)) in entries.iter().enumerate() {
        let _ = write!(
            out,
            "\n    /// `{s}`\n    pub const {name}: Atom = Atom({});\n",
            i + 1
        );
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names() {
        assert_eq!(default_const("accept-charset"), "ACCEPT_CHARSET");
        assert_eq!(default_const("xlink:href"), "XLINK_HREF");
        assert!(valid_const("H1"));
        assert!(!valid_const("1H"));
        assert!(!valid_const("a"));
    }

    #[test]
    fn case_collision_needs_explicit_name() {
        assert!(parse("foreignobject\nforeignObject\n").is_err());
        assert!(parse("foreignobject\nforeignObject FOREIGN_OBJECT\n").is_ok());
        assert!(parse("div\ndiv\n").is_err());
    }

    #[test]
    fn perfect_hash_is_perfect() {
        let words: Vec<String> = (0..500).map(|i| format!("w{i}")).collect();
        let mut strings = vec![""];
        strings.extend(words.iter().map(String::as_str));
        let t = build_perfect_hash(&strings).unwrap();
        for (i, s) in strings.iter().enumerate() {
            let h = hash_bytes(t.seed, s.as_bytes());
            let d = t.disp[(h as usize) & (t.disp.len() - 1)];
            let slot = (displace(h, d) as usize) & (t.slots.len() - 1);
            assert_eq!(usize::from(t.slots[slot]), i);
        }
    }
}
