//! `line_breaks`, `thai_words`, `thai_clusters` and `grapheme_boundaries` use no heap of their
//! own: with the output vector reserved in advance they make zero allocations (phase-2 design
//! §6, ADR 0018: the dictionary is a static trie).
//!
//! One test function only: the counter is global, and parallel tests would disturb it.

use resincore_testutil::alloc::AllocCounter;
use resincore_text::{
    LineBreakOptions, LineBreakStrictness, WordBreak, grapheme_boundaries, line_breaks,
    thai_clusters, thai_words,
};

#[global_allocator]
static ALLOC: AllocCounter = AllocCounter::new();

/// Gold text without the boundary marks, plus mixed scripts and author controls.
fn sample() -> String {
    let mut text = String::new();
    for file in [
        include_str!("data/thai-gold/news.txt"),
        include_str!("data/thai-gold/mixed.txt"),
        include_str!("data/thai-gold/colloquial.txt"),
    ] {
        for line in file.lines().filter(|l| !l.starts_with('#')) {
            text.extend(line.chars().filter(|&c| c != '|'));
            text.push('\n');
        }
    }
    text.push_str(
        "ประชา\u{200B}ชน กิน\u{2060}ข้าว ab\u{00AD}cd 漢字 한국어 👩\u{200D}💻 🇹🇭 ສະບາຍດີ\r\n",
    );
    text
}

#[test]
fn no_heap_allocation() {
    ALLOC.count_only_this_thread(); // the harness allocates on other threads
    let text = sample();
    let mut breaks = Vec::with_capacity(text.len() + 1);
    let mut offsets = Vec::with_capacity(text.len() + 1);
    for word_break in [WordBreak::Normal, WordBreak::BreakAll, WordBreak::KeepAll] {
        for line_break in [
            LineBreakStrictness::Auto,
            LineBreakStrictness::Loose,
            LineBreakStrictness::Normal,
            LineBreakStrictness::Strict,
            LineBreakStrictness::Anywhere,
        ] {
            let opts = LineBreakOptions {
                word_break,
                line_break,
            };
            let ((), usage) = ALLOC.measure(|| line_breaks(&text, &opts, &mut breaks));
            assert_eq!(usage.allocs, 0, "line_breaks {opts:?}");
            assert!(!breaks.is_empty());
        }
    }
    let ((), usage) = ALLOC.measure(|| thai_words(&text, &mut offsets));
    assert_eq!(usage.allocs, 0, "thai_words");
    assert!(offsets.len() > 1000);
    let ((), usage) = ALLOC.measure(|| thai_clusters(&text, &mut offsets));
    assert_eq!(usage.allocs, 0, "thai_clusters");
    let ((), usage) = ALLOC.measure(|| grapheme_boundaries(&text, &mut offsets));
    assert_eq!(usage.allocs, 0, "grapheme_boundaries");
    assert!(offsets.len() > 1000);
}
