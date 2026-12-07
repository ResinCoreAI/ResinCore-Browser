#![no_main]
//! Fuzz target `linebreak` (phase-2 design §13).
//!
//! Any UTF-8 text with any CSS `word-break` / `line-break` combination (chosen by the first
//! byte): `line_breaks` finishes without panicking, its offsets are ascending, non-zero and on
//! char boundaries, the last one is the end of the text and mandatory, a mandatory break
//! follows every line feed, and no break falls inside a Thai cluster.

use libfuzzer_sys::fuzz_target;
use resincore_text::{BreakKind, LineBreakOptions, LineBreakStrictness, WordBreak, line_breaks};

const WORD_BREAK: [WordBreak; 3] = [WordBreak::Normal, WordBreak::BreakAll, WordBreak::KeepAll];
const LINE_BREAK: [LineBreakStrictness; 5] = [
    LineBreakStrictness::Auto,
    LineBreakStrictness::Loose,
    LineBreakStrictness::Normal,
    LineBreakStrictness::Strict,
    LineBreakStrictness::Anywhere,
];

fn is_thai_letter(c: char) -> bool {
    matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}')
}

/// Does a boundary at `b` split a Thai cluster? (Independent of the segmenter's own rules.)
fn splits_cluster(text: &str, b: usize) -> bool {
    let before = text[..b].chars().next_back();
    // A ZWJ continues the cluster only after a Thai letter.
    let zwj_after_thai = before == Some('\u{200D}')
        && text[..b].chars().rev().nth(1).is_some_and(is_thai_letter);
    let after = text[b..].chars().next();
    match (before, after) {
        (Some(p), Some(n)) => {
            let never_starts = matches!(
                n,
                '\u{0E30}'..='\u{0E3A}' | '\u{0E45}' | '\u{0E47}'..='\u{0E4E}'
            );
            let never_ends = matches!(p, '\u{0E40}'..='\u{0E44}');
            (never_starts && (is_thai_letter(p) || zwj_after_thai))
                || (never_ends && is_thai_letter(n))
        }
        _ => false,
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    let text = String::from_utf8_lossy(rest);
    let opts = LineBreakOptions {
        word_break: WORD_BREAK[usize::from(selector) % 3],
        line_break: LINE_BREAK[usize::from(selector / 3) % 5],
    };
    let mut out = Vec::new();
    line_breaks(&text, &opts, &mut out);

    if text.is_empty() {
        assert!(out.is_empty());
        return;
    }
    assert_eq!(out.last(), Some(&(text.len() as u32, BreakKind::Mandatory)));
    let mut last = 0u32;
    for &(b, _) in &out {
        assert!(b > last, "offsets not ascending: {out:?}");
        assert!(text.is_char_boundary(b as usize));
        assert!(!splits_cluster(&text, b as usize), "cluster split at {b}");
        last = b;
    }
    for (i, c) in text.char_indices() {
        if c == '\n' {
            let at = (i + 1) as u32;
            assert!(
                out.contains(&(at, BreakKind::Mandatory)),
                "no mandatory break after LF at {i}"
            );
        }
    }
});
