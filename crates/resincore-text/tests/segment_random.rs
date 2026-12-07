//! Deterministic random inputs with the properties of the `linebreak` and `thai_segment` fuzz
//! targets, so they also run in `cargo test`: ascending offsets on char boundaries, no
//! boundary inside a Thai cluster, word boundaries are cluster boundaries, no panic.

use resincore_text::{
    BreakKind, LineBreakOptions, LineBreakStrictness, WordBreak, grapheme_boundaries, line_breaks,
    thai_clusters, thai_words,
};

fn is_thai_letter(c: char) -> bool {
    matches!(c, '\u{0E01}'..='\u{0E3A}' | '\u{0E40}'..='\u{0E4E}')
}

fn splits_cluster(text: &str, b: usize) -> bool {
    let before = text[..b].chars().next_back();
    // A ZWJ continues the cluster only after a Thai letter.
    let zwj_after_thai =
        before == Some('\u{200D}') && text[..b].chars().rev().nth(1).is_some_and(is_thai_letter);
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

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
}

const EXTRA: [char; 16] = [
    ' ',
    '\n',
    '\r',
    '\u{200B}',
    '\u{200D}',
    '\u{2060}',
    '\u{00AD}',
    '\u{0301}',
    'a',
    '1',
    '(',
    ')',
    '漢',
    '👍',
    '\u{1F3FD}',
    'ສ',
];

fn random_text(rng: &mut Rng) -> String {
    let len = rng.next() % 40;
    (0..len)
        .map(|_| {
            let r = rng.next();
            if r % 4 == 0 {
                EXTRA[(r >> 8) as usize % EXTRA.len()]
            } else {
                char::from_u32(0x0E01 + (r >> 8) % 0x5B).unwrap_or(' ')
            }
        })
        .collect()
}

#[test]
fn random_thai_properties() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::new();
    let mut words = Vec::new();
    let mut clusters = Vec::new();
    let mut graphemes = Vec::new();
    let cases = std::env::var("RESINCORE_RANDOM_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000u32);
    for _ in 0..cases {
        let text = random_text(&mut rng);
        thai_words(&text, &mut words);
        thai_clusters(&text, &mut clusters);
        for list in [&words, &clusters] {
            assert!(list.windows(2).all(|w| w[0] < w[1]), "{text:?} {list:?}");
            for &b in list.iter() {
                assert!(text.is_char_boundary(b as usize), "{text:?} {b}");
                assert!(!splits_cluster(&text, b as usize), "{text:?} split at {b}");
            }
        }
        for b in &words {
            assert!(
                clusters.binary_search(b).is_ok(),
                "{text:?}: word {b} not a cluster"
            );
        }
        grapheme_boundaries(&text, &mut graphemes);
        assert!(graphemes.windows(2).all(|w| w[0] < w[1]));
        for word_break in [WordBreak::Normal, WordBreak::BreakAll, WordBreak::KeepAll] {
            for line_break in [
                LineBreakStrictness::Auto,
                LineBreakStrictness::Strict,
                LineBreakStrictness::Anywhere,
            ] {
                let opts = LineBreakOptions {
                    word_break,
                    line_break,
                };
                line_breaks(&text, &opts, &mut out);
                assert!(out.windows(2).all(|w| w[0].0 < w[1].0), "{text:?} {out:?}");
                if !text.is_empty() {
                    assert_eq!(out.last(), Some(&(text.len() as u32, BreakKind::Mandatory)));
                }
                for &(b, _) in &out {
                    assert!(b > 0 && text.is_char_boundary(b as usize));
                    assert!(
                        !splits_cluster(&text, b as usize),
                        "{opts:?} {text:?} split at {b}"
                    );
                }
                // A mandatory break follows every line feed.
                for (i, _) in text.match_indices('\n') {
                    let at = (i + 1) as u32;
                    assert!(
                        out.contains(&(at, BreakKind::Mandatory)),
                        "{opts:?} {text:?}: no mandatory break after LF at {i}"
                    );
                }
            }
        }
    }
}
