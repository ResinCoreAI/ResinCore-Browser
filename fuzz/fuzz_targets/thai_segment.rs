#![no_main]
//! Fuzz target `thai_segment` (phase-2 design §13).
//!
//! Any UTF-8 text (bytes are also mapped into the Thai block so most inputs are Thai):
//! `thai_words`, `thai_clusters` and `grapheme_boundaries` finish without panicking, their
//! offsets are strictly ascending and on char boundaries, no word or cluster boundary falls
//! inside a Thai cluster, and every word boundary is a cluster boundary.

use libfuzzer_sys::fuzz_target;
use resincore_text::{grapheme_boundaries, thai_clusters, thai_words};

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

fn check(text: &str, out: &[u32], what: &str) {
    let mut last = None;
    for &b in out {
        assert!(last.is_none_or(|l| b > l), "{what}: offsets not ascending: {out:?}");
        assert!(b as usize <= text.len() && text.is_char_boundary(b as usize));
        assert!(!splits_cluster(text, b as usize), "{what}: cluster split at {b}");
        last = Some(b);
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let text: String = if mode & 1 == 0 {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        // Each byte becomes a character of the Thai block, a space, ZWJ or ZWSP.
        rest.iter()
            .map(|&b| match b {
                0..=0x5B => char::from_u32(0x0E00 + u32::from(b)).unwrap_or(' '),
                0x5C..=0x5F => '\u{200D}',
                0x60..=0x63 => '\u{200B}',
                _ => ' ',
            })
            .collect()
    };
    let mut words = Vec::new();
    thai_words(&text, &mut words);
    check(&text, &words, "thai_words");
    let mut clusters = Vec::new();
    thai_clusters(&text, &mut clusters);
    check(&text, &clusters, "thai_clusters");
    for b in &words {
        assert!(clusters.binary_search(b).is_ok(), "word boundary {b} is not a cluster boundary");
    }
    let mut graphemes = Vec::new();
    grapheme_boundaries(&text, &mut graphemes);
    if !text.is_empty() {
        assert_eq!(graphemes.last(), Some(&(text.len() as u32)));
    }
    let mut last = 0;
    for &b in &graphemes {
        assert!(b > last && text.is_char_boundary(b as usize));
        last = b;
    }
});
