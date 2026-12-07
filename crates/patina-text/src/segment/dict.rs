//! Lookup in the static Thai word trie (`cargo xtask gen thaidict`, layout in `dict_table.rs`).
//! No heap: the trie is one `static` array.

pub(crate) use super::dict_table::MAX_WORD_CHARS;
use super::dict_table::TRIE;

const LABEL_MASK: u32 = 0x7F;
const TERMINAL: u32 = 0x80;
const BASE_SHIFT: u32 = 8;

/// The root cell.
pub(crate) const ROOT: u32 = 0;

/// Trie code of `c` (1..=91 for U+0E01..U+0E5B), or `None` for any other character.
#[inline]
pub(crate) fn code(c: char) -> Option<u32> {
    match c as u32 {
        cp @ 0x0E01..=0x0E5B => Some(cp - 0x0E00),
        _ => None,
    }
}

/// The child of `cell` along `code`.
#[inline]
pub(crate) fn child(cell: u32, code: u32) -> Option<u32> {
    let v = *TRIE.get(cell as usize)?;
    let base = v >> BASE_SHIFT;
    if base == 0 {
        return None;
    }
    let t = base.checked_add(code)?;
    let tv = *TRIE.get(t as usize)?;
    (tv & LABEL_MASK == code).then_some(t)
}

/// Does a word end at `cell`?
#[inline]
pub(crate) fn is_terminal(cell: u32) -> bool {
    TRIE.get(cell as usize).is_some_and(|v| v & TERMINAL != 0)
}

/// Size of the trie in bytes (`text.thaidict_bytes`).
pub(crate) fn size_bytes() -> usize {
    std::mem::size_of_val(&TRIE)
}

/// Is `word` in the dictionary?
#[cfg(test)]
pub(crate) fn contains(word: &str) -> bool {
    let mut cell = ROOT;
    for c in word.chars() {
        let Some(next) = code(c).and_then(|k| child(cell, k)) else {
            return false;
        };
        cell = next;
    }
    !word.is_empty() && is_terminal(cell)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups() {
        assert!(contains("กก"));
        assert!(contains("ประชาชน"));
        assert!(contains("โควิด")); // supplement
        assert!(!contains("กกกกก"));
        assert!(!contains(""));
        assert!(!contains("abc"));
        assert!(size_bytes() <= 600 * 1024);
    }

    const _: () = assert!(super::super::dict_table::WORD_COUNT > 26_000);
}
