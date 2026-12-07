//! Generator `thaidict` (phase-2 design §6, ADR 0018): the static Thai word trie of
//! `resincore-text`.
//!
//! Inputs:
//!
//! - `icu-79.1/thaidict.txt` from `xtask/data-sources.lock` (ICU's Thai word list, Unicode
//!   License v3; verified in ADR 0018), fetched by `cargo xtask fetch-data`.
//! - `crates/resincore-text/data/thai-words/supplement.txt`: a short team-written list of words
//!   the ICU list lacks (committed, repository license).
//!
//! Output: `crates/resincore-text/src/segment/dict_table.rs`, a double-array trie in one static
//! `[u32]` array, searched without any heap.
//!
//! - Alphabet: U+0E01..U+0E5B as codes 1..=91 (`cp - 0x0E00`); a word with any other
//!   character is rejected.
//! - Cell: bits 0..7 the label (the code of the edge into this cell, 0 = free), bit 7 the
//!   terminal flag, bits 8..32 the base (0 = no children). The child of cell `s` for code `c`
//!   is cell `base(s) + c` when that cell's label is `c`. Every cell with children has its own
//!   base, which is what makes a label check sufficient: two parents never share a base, so
//!   a cell's label identifies its parent.
//! - Cell 0 is the root.
//!
//! Every word is looked up again in the encoded trie, and the number of terminal cells must
//! equal the number of distinct words, before anything is written. Without the cache, `--check`
//! verifies that the recorded source hashes match the lock and the committed supplement.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{Generated, Output, header, sha256_hex};
use crate::Result;
use crate::data;

const ICU_DICT: &str = "icu-79.1/thaidict.txt";
const SUPPLEMENT: &str = "crates/resincore-text/data/thai-words/supplement.txt";
const TABLE_PATH: &str = "crates/resincore-text/src/segment/dict_table.rs";

/// Size budget of the trie (phase-2 design §12, `text.thaidict_bytes`).
const BUDGET: usize = 600 * 1024;
/// Longest accepted word, in characters.
const MAX_WORD_CHARS: usize = 80;

const LABEL_MASK: u32 = 0x7F;
const TERMINAL: u32 = 0x80;
const BASE_SHIFT: u32 = 8;
const MAX_BASE: usize = (1 << 24) - 1;

/// Produce the generated files for `thaidict`.
pub fn generate(root: &Path) -> Result<Generated> {
    let supplement =
        std::fs::read(root.join(SUPPLEMENT)).map_err(|e| format!("{SUPPLEMENT}: {e}"))?;
    let Some(icu) = data::read_cached(root, ICU_DICT)? else {
        return offline_check(root, &supplement);
    };
    let mut words = Vec::new();
    let icu_count = parse_words(&icu, ICU_DICT, &mut words)?;
    let sup_count = parse_words(&supplement, SUPPLEMENT, &mut words)?;
    words.sort_unstable();
    words.dedup();

    let trie = build(&words)?;
    verify(&trie, &words)?;
    let size = trie.len() * 4;
    let max_chars = words.iter().map(Vec::len).max().unwrap_or(0);
    eprintln!(
        "gen thaidict: {icu_count} ICU words + {sup_count} supplement words = {} distinct, {} cells, {size} bytes",
        words.len(),
        trie.len()
    );
    if size > BUDGET {
        return Err(format!(
            "thai trie is {size} bytes, over the {BUDGET} byte budget"
        ));
    }

    let mut out = header("thaidict", &[(ICU_DICT, &icu), (SUPPLEMENT, &supplement)]);
    out.push_str(
        "//! Thai word trie (phase-2 design §6, ADR 0018). Double array in one `[u32]`:\n\
         //! bits 0..7 label (code of the edge into the cell, 0 = free), bit 7 terminal,\n\
         //! bits 8..32 base (0 = no children). Code of a character: `cp - 0x0E00` for\n\
         //! U+0E01..U+0E5B. Child of `s` for code `c`: cell `base(s) + c` if its label is `c`.\n\
         //! Word list: ICU 79.1 `thaidict.txt` (Unicode License v3, notice in\n\
         //! `crates/resincore-text/data/thai-words/LICENSE-ICU`) and the team supplement.\n\n",
    );
    out.push_str(&format!(
        "/// Number of distinct words in the trie.\n\
         #[allow(dead_code)] // tests\n\
         pub(crate) const WORD_COUNT: usize = {};\n\n\
         /// Longest word, in characters.\n\
         pub(crate) const MAX_WORD_CHARS: usize = {max_chars};\n\n\
         /// Trie cells.\n\
         #[rustfmt::skip]\n\
         pub(crate) static TRIE: [u32; {}] = [\n",
        words.len(),
        trie.len()
    ));
    for chunk in trie.chunks(12) {
        out.push_str("   ");
        for v in chunk {
            out.push_str(&format!(" {v},"));
        }
        out.push('\n');
    }
    out.push_str("];\n");

    Ok(Generated::Files(vec![Output {
        path: PathBuf::from(TABLE_PATH),
        contents: out,
    }]))
}

/// Without the cache: recorded hashes must match the lock and the committed supplement.
fn offline_check(root: &Path, supplement: &[u8]) -> Result<Generated> {
    let src = data::source(root, ICU_DICT)?;
    let text = std::fs::read_to_string(root.join(TABLE_PATH)).map_err(|e| {
        format!("{TABLE_PATH}: {e} (run `cargo xtask fetch-data` and `cargo xtask gen thaidict`)")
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
    if recorded.get(ICU_DICT) != Some(&src.sha256.as_str()) {
        return Err(format!(
            "{TABLE_PATH}: source hash of {ICU_DICT} does not match {} (run `cargo xtask fetch-data` and `cargo xtask gen thaidict`)",
            data::LOCK_FILE
        ));
    }
    if recorded.get(SUPPLEMENT).copied() != Some(sha256_hex(supplement).as_str()) {
        return Err(format!(
            "{TABLE_PATH}: {SUPPLEMENT} changed since the trie was generated (run `cargo xtask fetch-data` and `cargo xtask gen thaidict`)"
        ));
    }
    Ok(Generated::Skipped(
        "source hashes match the lock and the supplement; run cargo xtask fetch-data for a full check".into(),
    ))
}

/// Append the words of a list (one per line, `#` comments, optional BOM) as code sequences.
fn parse_words(bytes: &[u8], file: &str, out: &mut Vec<Vec<u8>>) -> Result<usize> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{file}: {e}"))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut count = 0;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let codes: Vec<u8> = line
            .chars()
            .map(|c| match c as u32 {
                cp @ 0x0E01..=0x0E5B => Ok((cp - 0x0E00) as u8),
                _ => Err(format!(
                    "{file}:{}: `{line}` has a character outside U+0E01..U+0E5B",
                    n + 1
                )),
            })
            .collect::<Result<_>>()?;
        if codes.len() > MAX_WORD_CHARS {
            return Err(format!(
                "{file}:{}: word longer than {MAX_WORD_CHARS} characters",
                n + 1
            ));
        }
        out.push(codes);
        count += 1;
    }
    if count == 0 {
        return Err(format!("{file}: no words"));
    }
    Ok(count)
}

/// Build the double array from sorted, distinct words.
fn build(words: &[Vec<u8>]) -> Result<Vec<u32>> {
    // Plain pointer trie first: children sorted by code.
    struct Node {
        children: Vec<(u8, usize)>,
        terminal: bool,
    }
    let mut nodes = vec![Node {
        children: Vec::new(),
        terminal: false,
    }];
    for w in words {
        let mut cur = 0;
        for &c in w {
            cur = match nodes[cur].children.iter().find(|(k, _)| *k == c) {
                Some(&(_, next)) => next,
                None => {
                    nodes.push(Node {
                        children: Vec::new(),
                        terminal: false,
                    });
                    let next = nodes.len() - 1;
                    nodes[cur].children.push((c, next));
                    next
                }
            };
        }
        nodes[cur].terminal = true;
    }
    for n in &mut nodes {
        n.children.sort_unstable();
    }

    // Place nodes breadth first. `cell_of[node]` is the cell index of each node.
    let mut cells: Vec<u32> = vec![0; 1];
    let mut used_base: Vec<bool> = vec![true; 1]; // base 0 means "no children"
    let mut cell_of = vec![usize::MAX; nodes.len()];
    cell_of[0] = 0;
    let mut first_free = 1usize;
    let mut queue = std::collections::VecDeque::from([0usize]);
    while let Some(node) = queue.pop_front() {
        let cell = cell_of[node];
        if nodes[node].terminal {
            cells[cell] |= TERMINAL;
        }
        let children = &nodes[node].children;
        if children.is_empty() {
            continue;
        }
        let min_code = usize::from(children[0].0);
        let mut base = first_free.saturating_sub(min_code).max(1);
        loop {
            let base_free = used_base.get(base).is_none_or(|u| !*u);
            let fits = base_free
                && children.iter().all(|&(c, _)| {
                    cells
                        .get(base + usize::from(c))
                        .is_none_or(|v| *v & LABEL_MASK == 0)
                });
            if fits {
                break;
            }
            base += 1;
        }
        if base > MAX_BASE {
            return Err("thai trie: base out of range".into());
        }
        if used_base.len() <= base {
            used_base.resize(base + 1, false);
        }
        used_base[base] = true;
        cells[cell] |= (base as u32) << BASE_SHIFT;
        for &(c, child) in children {
            let t = base + usize::from(c);
            if cells.len() <= t {
                cells.resize(t + 1, 0);
            }
            cells[t] |= u32::from(c);
            cell_of[child] = t;
            queue.push_back(child);
        }
        while cells.get(first_free).is_some_and(|v| *v & LABEL_MASK != 0) {
            first_free += 1;
        }
    }
    Ok(cells)
}

/// Same walk as `resincore-text`'s `segment::dict`.
fn child(trie: &[u32], cell: usize, code: u8) -> Option<usize> {
    let base = (trie[cell] >> BASE_SHIFT) as usize;
    if base == 0 {
        return None;
    }
    let t = base + usize::from(code);
    (trie.get(t)? & LABEL_MASK == u32::from(code)).then_some(t)
}

fn verify(trie: &[u32], words: &[Vec<u8>]) -> Result<()> {
    for w in words {
        let mut cell = 0;
        for &c in w {
            cell = child(trie, cell, c).ok_or("thai trie: a word is missing")?;
        }
        if trie[cell] & TERMINAL == 0 {
            return Err("thai trie: a word is not terminal".into());
        }
    }
    let terminals = trie.iter().filter(|v| *v & TERMINAL != 0).count();
    if terminals != words.len() {
        return Err(format!(
            "thai trie: {terminals} terminal cells for {} words",
            words.len()
        ));
    }
    // A few non-words must be absent.
    for probe in [&[0x01u8, 0x01, 0x01, 0x01, 0x01][..], &[0x5B, 0x5B][..]] {
        let mut cell = Some(0);
        for &c in probe {
            cell = cell.and_then(|s| child(trie, s, c));
        }
        if cell.is_some_and(|s| trie[s] & TERMINAL != 0) {
            return Err("thai trie: a non-word is terminal".into());
        }
    }
    Ok(())
}
