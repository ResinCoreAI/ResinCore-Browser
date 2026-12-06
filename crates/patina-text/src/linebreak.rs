//! UAX #14 line breaking (WP-S, phase-2 design §6).
//!
//! [`line_breaks`] implements the Unicode 18.0.0 line breaking algorithm (LB1–LB31, rules as
//! numbered in `LineBreakTest.html`) with two layers on top:
//!
//! - **Thai** (class SA, U+0E01..U+0E4E): runs are cut at dictionary word boundaries from
//!   [`crate::segment`], never inside a Thai Character Cluster. Other SA scripts (Lao, Khmer,
//!   Myanmar, Tai Tham, ...) are cut at grapheme cluster boundaries for now.
//! - **CSS** `word-break` and `line-break` ([`LineBreakOptions`]).
//!
//! Author controls win over the dictionary because they are not SA and so end the run: ZWSP
//! (U+200B, also what layout makes of `<wbr>`) allows a break, WORD JOINER (U+2060) and
//! ZWJ forbid one, SOFT HYPHEN allows one.

pub(crate) mod props;
mod tables;
mod uax14;

/// Kind of a line break opportunity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BreakKind {
    /// The line must end here (after BK, CR, LF, NL, and at the end of the text).
    Mandatory,
    /// The line may end here.
    Allowed,
}

/// CSS `word-break`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WordBreak {
    /// `normal`: UAX #14, Thai by dictionary.
    #[default]
    Normal,
    /// `break-all`: letters and digits (AL, HL, NU, and AI/SA resolved to AL) break like
    /// ideographs; Thai breaks at every cluster.
    BreakAll,
    /// `keep-all`: no breaks between ideographs, Hangul or letters (ID, CJ, H2, H3, JL, JV, JT
    /// break like AL); Thai keeps its dictionary breaks, as CSS Text 3 asks.
    KeepAll,
}

/// CSS `line-break`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineBreakStrictness {
    /// `auto`: same as `normal`.
    #[default]
    Auto,
    /// `loose`: as `normal`, and breaks are also allowed before the iteration marks
    /// 々 〻 ゝ ゞ ヽ ヾ.
    Loose,
    /// `normal`: small kana and the prolonged sound mark (class CJ) break like ideographs.
    Normal,
    /// `strict`: untailored UAX #14, CJ resolved to NS (this is what `LineBreakTest.txt`
    /// checks).
    Strict,
    /// `anywhere`: a break is allowed between any two grapheme clusters, ignoring every rule
    /// except mandatory breaks; Thai still breaks only between clusters.
    Anywhere,
}

/// Options of [`line_breaks`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LineBreakOptions {
    /// CSS `word-break`.
    pub word_break: WordBreak,
    /// CSS `line-break`.
    pub line_break: LineBreakStrictness,
}

/// Line break opportunities of `text`: `(byte offset after the break, kind)`, in ascending
/// order of offset, one entry per offset.
///
/// - Offset 0 is never reported. For non-empty text the last entry is
///   `(text.len(), Mandatory)` (rule LB3); empty text gives nothing.
/// - A mandatory break after BK, CR, LF or NL is reported at the offset after it (after both
///   characters of CR LF).
/// - `out` is cleared first and nothing else is allocated: the Thai dictionary is static and
///   scratch space is fixed-size.
/// - Texts over [`crate::segment::MAX_TEXT_BYTES`] are processed up to that length (offsets
///   are `u32`).
pub fn line_breaks(text: &str, opts: &LineBreakOptions, out: &mut Vec<(u32, BreakKind)>) {
    out.clear();
    let text = crate::segment::clamp(text);
    if text.is_empty() {
        return;
    }
    if opts.line_break == LineBreakStrictness::Anywhere {
        uax14::anywhere(text, out);
    } else {
        uax14::breaks(text, opts, out);
    }
}
