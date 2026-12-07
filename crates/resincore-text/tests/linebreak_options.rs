//! Behaviour of `line_breaks` beyond the conformance file: Thai runs, author controls and the
//! CSS options (phase-2 design §6).

use resincore_text::BreakKind::{Allowed, Mandatory};
use resincore_text::{
    BreakKind, LineBreakOptions, LineBreakStrictness, WordBreak, line_breaks, thai_clusters,
    thai_words,
};

fn breaks_with(text: &str, opts: LineBreakOptions) -> Vec<(u32, BreakKind)> {
    let mut out = vec![(99, Allowed)]; // must be cleared
    line_breaks(text, &opts, &mut out);
    out
}

fn breaks(text: &str) -> Vec<(u32, BreakKind)> {
    breaks_with(text, LineBreakOptions::default())
}

/// The pieces of `text` between allowed breaks (mandatory breaks also cut).
fn pieces(text: &str, opts: LineBreakOptions) -> Vec<&str> {
    let mut out = Vec::new();
    let mut last = 0;
    for (b, _) in breaks_with(text, opts) {
        out.push(&text[last..b as usize]);
        last = b as usize;
    }
    out
}

fn normal() -> LineBreakOptions {
    LineBreakOptions::default()
}

#[test]
fn empty_and_end_of_text() {
    assert!(breaks("").is_empty());
    assert_eq!(breaks("a"), [(1, Mandatory)]);
    assert_eq!(breaks("a b"), [(2, Allowed), (3, Mandatory)]);
}

#[test]
fn mandatory_breaks() {
    assert_eq!(breaks("a\nb"), [(2, Mandatory), (3, Mandatory)]);
    assert_eq!(breaks("a\r\nb"), [(3, Mandatory), (4, Mandatory)]);
    assert_eq!(breaks("a\n"), [(2, Mandatory)]);
    assert_eq!(breaks("a\u{2028}b"), [(4, Mandatory), (5, Mandatory)]);
}

#[test]
fn thai_breaks_at_words() {
    assert_eq!(pieces("ฉันกินข้าว", normal()), ["ฉัน", "กิน", "ข้าว"]);
    // ICU's list has วัน and นี้ but not วันนี้; either split is a valid line break.
    assert_eq!(
        pieces("วันนี้อากาศดีมาก", normal()),
        ["วัน", "นี้", "อากาศ", "ดี", "มาก"]
    );
    // ๆ joins the word before it.
    assert_eq!(pieces("ดีๆมาก", normal()), ["ดีๆ", "มาก"]);
    // Space: break after it.
    assert_eq!(pieces("ไป ไหน", normal()), ["ไป ", "ไหน"]);
}

#[test]
fn thai_next_to_numbers_and_latin() {
    // LB23: letters and digits stay together; the Thai run edges follow UAX #14.
    assert_eq!(pieces("ราคา100บาท", normal()), ["ราคา100บาท"]);
    assert_eq!(pieces("ใช้iPhoneรุ่นใหม่", normal()), ["ใช้iPhoneรุ่น", "ใหม่"]);
    // Closing punctuation never starts a line.
    assert_eq!(pieces("(ไทย)", normal()), ["(ไทย)"]);
}

#[test]
fn author_controls_win() {
    // ZWSP inside a word allows a break the dictionary would not make.
    assert_eq!(pieces("ประชา\u{200B}ชน", normal()), ["ประชา\u{200B}", "ชน"]);
    // WORD JOINER forbids the break between two words.
    assert_eq!(pieces("กิน\u{2060}ข้าว", normal()), ["กิน\u{2060}ข้าว"]);
    // ZWJ after a Thai cluster forbids the break after it.
    assert_eq!(pieces("กิน\u{200D}ข้าว", normal()), ["กิน\u{200D}ข้าว"]);
    // SOFT HYPHEN allows a break after it.
    assert_eq!(pieces("ประชา\u{00AD}ชน", normal()), ["ประชา\u{00AD}", "ชน"]);
    // NO-BREAK SPACE does not break.
    assert_eq!(pieces("ไป\u{00A0}ไหน", normal()), ["ไป\u{00A0}ไหน"]);
}

#[test]
fn word_break_break_all() {
    let opts = LineBreakOptions {
        word_break: WordBreak::BreakAll,
        ..normal()
    };
    assert_eq!(pieces("abc", opts), ["a", "b", "c"]);
    // Punctuation rules still apply.
    assert_eq!(pieces("ab.", opts), ["a", "b."]);
    // Thai: every cluster, never inside one.
    assert_eq!(pieces("เกิดขึ้น", opts), ["เกิด", "ขึ้", "น"]);
    let mut clusters = Vec::new();
    thai_clusters("เกิดขึ้น", &mut clusters);
    assert_eq!(clusters, [0, 12, 21, 24]);
}

#[test]
fn word_break_keep_all() {
    let opts = LineBreakOptions {
        word_break: WordBreak::KeepAll,
        ..normal()
    };
    assert_eq!(pieces("漢字漢字", normal()).len(), 4);
    assert_eq!(pieces("漢字漢字", opts), ["漢字漢字"]);
    assert_eq!(pieces("한국어 문장", opts), ["한국어 ", "문장"]);
    // Thai keeps its dictionary breaks (CSS Text 3).
    assert_eq!(pieces("ฉันกินข้าว", opts), ["ฉัน", "กิน", "ข้าว"]);
}

#[test]
fn line_break_strictness() {
    let with = |line_break| LineBreakOptions {
        line_break,
        ..normal()
    };
    // Small kana (CJ): no break before it only in strict.
    assert_eq!(pieces("あぁ", with(LineBreakStrictness::Strict)), ["あぁ"]);
    assert_eq!(
        pieces("あぁ", with(LineBreakStrictness::Normal)),
        ["あ", "ぁ"]
    );
    assert_eq!(
        pieces("あぁ", with(LineBreakStrictness::Auto)),
        ["あ", "ぁ"]
    );
    // Iteration mark: break before it only in loose.
    assert_eq!(pieces("あ々", with(LineBreakStrictness::Normal)), ["あ々"]);
    assert_eq!(
        pieces("あ々", with(LineBreakStrictness::Loose)),
        ["あ", "々"]
    );
}

#[test]
fn line_break_anywhere() {
    let opts = LineBreakOptions {
        line_break: LineBreakStrictness::Anywhere,
        ..normal()
    };
    assert_eq!(
        breaks_with("a b", opts),
        [(1, Allowed), (2, Allowed), (3, Mandatory)]
    );
    assert_eq!(
        breaks_with("a\nb", opts),
        [(1, Allowed), (2, Mandatory), (3, Mandatory)]
    );
    // Thai: clusters, not grapheme clusters (เ stays with ก).
    assert_eq!(pieces("เกิดขึ้น", opts), ["เกิด", "ขึ้", "น"]);
    // Emoji sequences are one grapheme cluster.
    assert_eq!(pieces("a👩\u{200D}💻", opts), ["a", "👩\u{200D}💻"]);
}

#[test]
fn following_vowel_after_a_stray_thai_mark() {
    // ั attaches to the emoji modifier (LB9); ะ starts a new Thai run but must not start a line.
    for line_break in [LineBreakStrictness::Auto, LineBreakStrictness::Anywhere] {
        let opts = LineBreakOptions {
            line_break,
            ..normal()
        };
        let text = "\u{1F3FD}\u{0E31}\u{0E30}";
        assert!(
            breaks_with(text, opts)
                .iter()
                .all(|&(b, _)| b as usize != text.len() - 3),
            "{line_break:?}"
        );
    }
}

#[test]
fn other_sa_scripts_break_at_grapheme_clusters() {
    // Lao (SA, no dictionary yet): grapheme clusters; ະ and າ are letters (Lo), ີ is a mark.
    assert_eq!(pieces("ສະບາຍດີ", normal()), ["ສ", "ະ", "ບ", "າ", "ຍ", "ດີ"]);
}

#[test]
fn thai_words_api() {
    let mut out = vec![7];
    thai_words("", &mut out);
    assert!(out.is_empty());
    thai_words("abc ฉันกินข้าว 123 ไป", &mut out);
    let text = "abc ฉันกินข้าว 123 ไป";
    let starts: Vec<&str> = out
        .windows(2)
        .map(|w| &text[w[0] as usize..w[1] as usize])
        .collect();
    assert_eq!(starts, ["ฉัน", "กิน", "ข้าว", " 123 ", "ไป"]);
}

#[test]
fn ascending_and_distinct() {
    let text = "ภาษาไทย ABC 123, (วงเล็บ) \u{200B}ประชาชน\n\nสวัสดี 👍🏽 🇹🇭";
    for word_break in [WordBreak::Normal, WordBreak::BreakAll, WordBreak::KeepAll] {
        for line_break in [
            LineBreakStrictness::Auto,
            LineBreakStrictness::Loose,
            LineBreakStrictness::Normal,
            LineBreakStrictness::Strict,
            LineBreakStrictness::Anywhere,
        ] {
            let out = breaks_with(
                text,
                LineBreakOptions {
                    word_break,
                    line_break,
                },
            );
            assert!(out.windows(2).all(|w| w[0].0 < w[1].0), "{out:?}");
            assert_eq!(out.last(), Some(&(text.len() as u32, Mandatory)));
            assert!(
                out.iter()
                    .all(|&(b, _)| text.is_char_boundary(b as usize) && b > 0)
            );
        }
    }
}
