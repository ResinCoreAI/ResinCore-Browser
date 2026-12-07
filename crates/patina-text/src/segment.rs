//! Thai character clusters, dictionary segmentation and grapheme boundaries (WP-S, phase-2
//! design §6).
//!
//! - [`thai_words`]: word boundaries of the Thai runs of a text (dictionary maximal matching
//!   over Thai Character Clusters). Every boundary is a cluster boundary.
//! - [`thai_clusters`]: Thai Character Cluster boundaries, for emergency breaks
//!   (`overflow-wrap`) and inter-character justification.
//! - [`grapheme_boundaries`]: UAX #29 extended grapheme cluster boundaries.
//!
//! Nothing here allocates outside the caller's `out` vector: the dictionary is a static
//! double-array trie (`cargo xtask gen thaidict`) and all scratch space is fixed-size.

mod dict;
mod dict_table;
mod grapheme;
pub(crate) mod tcc;
pub(crate) mod thai;
// UAX #29 word boundaries for double-click selection (phase-3 design §8, WP-IX).
mod word;

pub use word::{dictionary_word_boundaries, word_boundaries};

pub(crate) use grapheme::next_boundary as next_grapheme_boundary;

/// Texts longer than this many bytes are processed only up to the last character boundary at
/// or below it, because offsets are reported as `u32`.
pub const MAX_TEXT_BYTES: usize = u32::MAX as usize - 1;

/// `text` cut to at most [`MAX_TEXT_BYTES`] bytes, at a character boundary.
pub(crate) fn clamp(text: &str) -> &str {
    if text.len() <= MAX_TEXT_BYTES {
        return text;
    }
    let mut end = MAX_TEXT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}

/// End of the Thai run that starts at `start` (a Thai SA character): Thai SA characters and
/// the combining marks attached to them.
pub(crate) fn thai_run_end(text: &str, start: usize) -> usize {
    let mut end = start;
    for c in text.get(start..).unwrap_or("").chars() {
        let attach = tcc::cat(c) == tcc::Cat::Attach;
        if !(tcc::is_thai_sa(c) || (attach && end > start)) {
            break;
        }
        end += c.len_utf8();
    }
    end
}

/// Visit every Thai run of `text` as `(start, end)`.
fn thai_runs(text: &str, mut visit: impl FnMut(usize, usize)) {
    let mut pos = 0;
    while let Some(rest) = text.get(pos..) {
        let Some(off) = rest.find(tcc::is_thai_sa) else {
            break;
        };
        let start = pos + off;
        let end = thai_run_end(text, start);
        if end <= start {
            break;
        }
        visit(start, end);
        pos = end;
    }
}

/// Word boundaries of the Thai text in `text`: for every Thai run (Thai letters, vowels,
/// tone marks, `ๆ` and `ฯ`, with any combining marks attached to them), the byte offset where
/// it starts, the offset after every word inside it, and the offset where it ends. Offsets are
/// sorted and distinct. Text outside Thai runs produces nothing.
///
/// Every boundary is a Thai Character Cluster boundary: no offset ever falls before a vowel
/// or tone mark or after a leading vowel. `out` is cleared first; nothing else is allocated.
/// Texts over [`MAX_TEXT_BYTES`] are processed up to that length.
pub fn thai_words(text: &str, out: &mut Vec<u32>) {
    out.clear();
    let text = clamp(text);
    thai_runs(text, |start, end| {
        if out.last() != Some(&(start as u32)) {
            out.push(start as u32);
        }
        let run = text.get(start..end).unwrap_or("");
        for b in thai::Breaks::new(run, start, thai::Mode::Words) {
            out.push(b as u32);
        }
        out.push(end as u32);
    });
}

/// Thai Character Cluster boundaries of the Thai runs in `text`, in the same form as
/// [`thai_words`] (run start, every cluster boundary inside the run, run end).
///
/// A line may be broken at these offsets when nothing better exists (`overflow-wrap:
/// anywhere | break-word`): unlike grapheme clusters, Thai clusters never separate a leading
/// vowel from its consonant. `out` is cleared first.
pub fn thai_clusters(text: &str, out: &mut Vec<u32>) {
    out.clear();
    let text = clamp(text);
    thai_runs(text, |start, end| {
        if out.last() != Some(&(start as u32)) {
            out.push(start as u32);
        }
        let run = text.get(start..end).unwrap_or("");
        for b in thai::Breaks::new(run, start, thai::Mode::Clusters) {
            out.push(b as u32);
        }
        out.push(end as u32);
    });
}

/// Extended grapheme cluster boundaries (UAX #29, Unicode 18.0.0): the byte offset after every
/// cluster, ending with `text.len()`. Offset 0 is not reported; empty text gives nothing.
/// `out` is cleared first. Texts over [`MAX_TEXT_BYTES`] are processed up to that length.
pub fn grapheme_boundaries(text: &str, out: &mut Vec<u32>) {
    out.clear();
    let text = clamp(text);
    grapheme::boundaries(text, |b| out.push(b as u32));
}

/// Size of the static Thai dictionary in bytes (benchmark `text.thaidict_bytes`).
pub fn thai_dictionary_bytes() -> usize {
    dict::size_bytes()
}
