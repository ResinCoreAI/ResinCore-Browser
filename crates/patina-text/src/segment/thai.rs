//! Thai word segmentation by dictionary maximal matching (ARCHITECTURE §10.1).
//!
//! Works on one Thai run (Thai SA characters plus attached combining marks). From the current
//! position:
//!
//! 1. Collect the dictionary words that start here and end on a cluster boundary (TCC), by
//!    walking the trie cluster by cluster.
//! 2. For each candidate first word, look ahead up to two more words and take the chain of up
//!    to three words that reaches furthest; the first word of the best chain is cut. Ties go to
//!    the longer first word.
//! 3. With no candidate, the text is unknown: extend it cluster by cluster up to the first
//!    cluster boundary where a dictionary word starts.
//! 4. Never cut before `ๆ` or `ฯ`: they join the word before them.
//!
//! Memory is fixed: a small direct-mapped cache of candidate lists lives in the iterator. No
//! heap, no recursion, and every loop is bounded by the run length and the limits below.

use super::dict;
use super::tcc::cluster_end;

/// Most candidate word ends kept per position (the longest ones).
const MAX_CANDIDATES: usize = 16;
/// Slots of the candidate cache.
const CACHE_SLOTS: usize = 32;
/// Longest unknown stretch, in clusters, before it is cut regardless.
const MAX_UNKNOWN_CLUSTERS: usize = 48;

/// What boundaries to produce inside a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Word boundaries from the dictionary.
    Words,
    /// Every cluster boundary (for `word-break: break-all` and `line-break: anywhere`).
    Clusters,
}

#[derive(Clone, Copy)]
struct Slot {
    /// Position the list belongs to (`u32::MAX` = empty slot).
    key: u32,
    len: u8,
    ends: [u32; MAX_CANDIDATES],
}

const EMPTY: Slot = Slot {
    key: u32::MAX,
    len: 0,
    ends: [0; MAX_CANDIDATES],
};

/// Iterator over the boundaries strictly inside a Thai run, as offsets into the whole text.
pub(crate) struct Breaks<'a> {
    run: &'a str,
    base: usize,
    pos: usize,
    mode: Mode,
    cache: [Slot; CACHE_SLOTS],
}

impl<'a> Breaks<'a> {
    /// Boundaries inside `run`, which starts at byte `base` of the text.
    pub(crate) fn new(run: &'a str, base: usize, mode: Mode) -> Self {
        // Runs longer than u32::MAX bytes cannot occur (callers clamp the text), but stay safe.
        let run = if run.len() >= u32::MAX as usize {
            ""
        } else {
            run
        };
        Breaks {
            run,
            base,
            pos: 0,
            mode,
            cache: [EMPTY; CACHE_SLOTS],
        }
    }

    /// Ends of the dictionary words starting at `p`, ascending (copied out of the cache).
    fn candidates(&mut self, p: usize) -> ([u32; MAX_CANDIDATES], usize) {
        let slot = p % CACHE_SLOTS;
        if self.cache[slot].key == p as u32 {
            let s = &self.cache[slot];
            return (s.ends, usize::from(s.len));
        }
        let mut ends = [0u32; MAX_CANDIDATES];
        let mut len = 0usize;
        let mut cell = dict::ROOT;
        let mut q = p;
        let mut chars = 0usize;
        'walk: while q < self.run.len() {
            let e = cluster_end(self.run, q);
            if e <= q {
                break;
            }
            for c in self.run.get(q..e).unwrap_or("").chars() {
                chars += 1;
                if chars > dict::MAX_WORD_CHARS {
                    break 'walk;
                }
                match dict::code(c).and_then(|k| dict::child(cell, k)) {
                    Some(next) => cell = next,
                    None => break 'walk,
                }
            }
            if dict::is_terminal(cell) {
                if len == MAX_CANDIDATES {
                    ends.copy_within(1.., 0);
                    len -= 1;
                }
                ends[len] = e as u32;
                len += 1;
            }
            q = e;
        }
        self.cache[slot] = Slot {
            key: p as u32,
            len: len as u8,
            ends,
        };
        (ends, len)
    }

    /// End of the word that starts at `p` (`p < run.len()`).
    fn word_end(&mut self, p: usize) -> usize {
        let n = self.run.len();
        let (c1, n1) = self.candidates(p);
        if n1 == 0 {
            // Unknown text: extend to the first cluster boundary where a word starts.
            let mut q = cluster_end(self.run, p);
            let mut count = 1;
            while q < n && count < MAX_UNKNOWN_CLUSTERS && self.candidates(q).1 == 0 {
                let e = cluster_end(self.run, q);
                if e <= q {
                    break;
                }
                q = e;
                count += 1;
            }
            return q.max(p + 1).min(n);
        }
        let mut best_end = 0usize;
        let mut best_first = c1[n1 - 1] as usize;
        for &e1 in c1[..n1].iter().rev() {
            let e1 = e1 as usize;
            let mut reach = e1;
            if e1 < n {
                let (c2, n2) = self.candidates(e1);
                for &e2 in &c2[..n2] {
                    let e2 = e2 as usize;
                    let mut r = e2;
                    if e2 < n {
                        let (c3, n3) = self.candidates(e2);
                        if n3 > 0 {
                            r = c3[n3 - 1] as usize;
                        }
                    }
                    reach = reach.max(r);
                }
            }
            if reach > best_end {
                best_end = reach;
                best_first = e1;
            }
        }
        best_first
    }
}

impl Iterator for Breaks<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let n = self.run.len();
        while self.pos < n {
            let mut end = match self.mode {
                Mode::Words => self.word_end(self.pos),
                Mode::Clusters => cluster_end(self.run, self.pos),
            };
            if end <= self.pos {
                return None;
            }
            // ๆ and ฯ join the word before them.
            while let Some(c) = self.run.get(end..).and_then(|r| r.chars().next()) {
                if c != 'ๆ' && c != 'ฯ' {
                    break;
                }
                end = cluster_end(self.run, end);
            }
            self.pos = end;
            if end < n {
                return Some(self.base + end);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut start = 0;
        for b in Breaks::new(s, 0, Mode::Words).chain(std::iter::once(s.len())) {
            out.push(&s[start..b]);
            start = b;
        }
        out
    }

    #[test]
    fn simple_sentences() {
        assert_eq!(words("ฉันกินข้าว"), ["ฉัน", "กิน", "ข้าว"]);
        assert_eq!(words("ดีๆ"), ["ดีๆ"]);
        assert_eq!(words("ไปไหนมา"), ["ไป", "ไหน", "มา"]);
    }

    #[test]
    fn unknown_text_is_kept_on_clusters() {
        // Nonsense syllables: boundaries must still be cluster boundaries.
        for b in Breaks::new("ฆฆเฆฆิฆ", 0, Mode::Words) {
            let rest = &"ฆฆเฆฆิฆ"[b..];
            assert!(!rest.starts_with('\u{0E34}'));
        }
    }
}
