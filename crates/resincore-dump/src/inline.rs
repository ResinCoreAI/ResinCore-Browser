//! Inline formatting: whitespace collapsing and word wrapping (phase-1 design §9.2, §9.3).
//!
//! Text arrives in pieces (text nodes, marks such as `[1]` or `[ `). Outside preformatted
//! content, runs of ASCII whitespace collapse to one space and are dropped at the start and
//! end of a block. Lines break only at an ASCII space, after U+200B ZERO WIDTH SPACE and at
//! `<wbr>`; a run with no break opportunity that is wider than the line is put on a line of
//! its own and overflows. U+00A0 is an ordinary character. Finished lines (without margins)
//! collect in [`Inline::ready`] for the renderer to write.

use crate::roles::{is_ascii_ws, is_control};
use crate::width::char_width;

/// What separates the pending word from the line before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    /// Nothing: the word continues the line (no break allowed).
    None,
    /// A break opportunity without a space (U+200B, `<wbr>`).
    Break,
    /// One collapsible space (also a break opportunity).
    Space,
}

/// Line builder of one flow.
#[derive(Debug)]
pub(crate) struct Inline {
    /// Finished lines, oldest first.
    pub(crate) ready: Vec<String>,
    line: String,
    line_w: usize,
    /// The word being built; it joins `line` at the next gap or at a flush.
    word: String,
    word_w: usize,
    /// Gap between `line` and `word`.
    word_gap: Gap,
    /// Gap seen after `word` (applies once the next word starts).
    trail: Gap,
    /// Ignore whitespace until the next printed character (after marks such as `[ `).
    suppress_space: bool,
    /// Preformatted: whitespace kept, no wrapping.
    pub(crate) pre: bool,
    /// No line pushed since the last [`Inline::set_avail`].
    first_line: bool,
    avail_first: Option<usize>,
    avail_rest: Option<usize>,
    /// Bytes `line + word` may hold.
    limit: usize,
    /// `limit` was hit; the rest of the input was dropped.
    pub(crate) overflow: bool,
    /// Characters printed so far (tells whether an element produced any output).
    pub(crate) printed: u64,
}

impl Inline {
    /// An empty builder. `avail` is the line width (`None`: no wrapping); `limit` bounds the
    /// bytes of the line being built.
    pub(crate) fn new(avail: Option<usize>, limit: usize) -> Self {
        Self {
            ready: Vec::new(),
            line: String::new(),
            line_w: 0,
            word: String::new(),
            word_w: 0,
            word_gap: Gap::None,
            trail: Gap::None,
            suppress_space: false,
            pre: false,
            first_line: true,
            avail_first: avail,
            avail_rest: avail,
            limit,
            overflow: false,
            printed: 0,
        }
    }

    /// Width of the next line (`first`) and of the lines after it (`rest`).
    pub(crate) fn set_avail(&mut self, first: Option<usize>, rest: Option<usize>) {
        self.avail_first = first;
        self.avail_rest = rest;
        self.first_line = true;
    }

    fn avail(&self) -> Option<usize> {
        if self.first_line {
            self.avail_first
        } else {
            self.avail_rest
        }
    }

    /// Nothing pending (no partial line or word).
    pub(crate) fn is_idle(&self) -> bool {
        self.line.is_empty() && self.word.is_empty()
    }

    fn room(&mut self, extra: usize) -> bool {
        if self.overflow || self.line.len() + self.word.len() + extra > self.limit {
            self.overflow = true;
            return false;
        }
        true
    }

    fn push_line(&mut self) {
        self.ready.push(std::mem::take(&mut self.line));
        self.line_w = 0;
        self.first_line = false;
    }

    /// Move the pending word onto the line, wrapping first if it does not fit.
    fn commit(&mut self) {
        if self.word.is_empty() {
            return;
        }
        if self.line.is_empty() {
            std::mem::swap(&mut self.line, &mut self.word);
            self.line_w = self.word_w;
        } else {
            let sep = usize::from(self.word_gap == Gap::Space);
            let fits = self.word_gap == Gap::None
                || self
                    .avail()
                    .is_none_or(|a| self.line_w + sep + self.word_w <= a);
            if fits {
                if sep == 1 {
                    self.line.push(' ');
                }
                self.line.push_str(&self.word);
                self.line_w += sep + self.word_w;
            } else {
                self.push_line();
                std::mem::swap(&mut self.line, &mut self.word);
                self.line_w = self.word_w;
            }
        }
        self.word.clear();
        self.word_w = 0;
        self.word_gap = Gap::None;
    }

    /// Start a new word if a gap was seen after the current one.
    fn start_word(&mut self) {
        if self.trail != Gap::None {
            self.commit();
            self.word_gap = self.trail;
            self.trail = Gap::None;
        }
    }

    fn push_word_char(&mut self, c: char) {
        self.printed += 1;
        self.word.push(c);
        self.word_w += char_width(c);
    }

    fn push_pre(&mut self, c: char) {
        self.printed += 1;
        self.line.push(c);
    }

    fn push_pre_str(&mut self, s: &str) {
        self.printed += s.chars().count() as u64;
        self.line.push_str(s);
    }

    /// Text content (collapsed unless preformatted).
    pub(crate) fn text(&mut self, s: &str) {
        if !self.room(s.len()) {
            return;
        }
        if self.pre {
            for c in s.chars() {
                match c {
                    '\n' => self.push_line(),
                    c if c != '\t' && is_control(c) => {}
                    c => self.push_pre(c),
                }
            }
            return;
        }
        for c in s.chars() {
            if is_ascii_ws(c) {
                if self.suppress_space {
                    continue;
                }
                if !self.word.is_empty() {
                    self.trail = Gap::Space;
                } else if !self.line.is_empty() {
                    self.word_gap = Gap::Space;
                }
                continue;
            }
            if is_control(c) {
                continue;
            }
            self.start_word();
            self.push_word_char(c);
            self.suppress_space = false;
            if c == '\u{200B}' {
                self.trail = self.trail.max(Gap::Break);
            }
        }
    }

    /// A break opportunity without a space (`<wbr>`).
    pub(crate) fn wbr(&mut self) {
        if self.pre {
            return;
        }
        if !self.word.is_empty() {
            self.trail = self.trail.max(Gap::Break);
        } else if !self.line.is_empty() {
            self.word_gap = self.word_gap.max(Gap::Break);
        }
    }

    /// A mark printed as a unit: spaces inside it are kept and are not break opportunities.
    pub(crate) fn atom(&mut self, s: &str) {
        if !self.room(s.len()) {
            return;
        }
        if self.pre {
            self.push_pre_str(s);
            return;
        }
        self.start_word();
        s.chars().for_each(|c| self.push_word_char(c));
        self.suppress_space = false;
    }

    /// An opening mark (`[ `, `"`, `^`): like [`Inline::atom`], and whitespace right after it
    /// is dropped.
    pub(crate) fn open(&mut self, s: &str) {
        self.atom(s);
        if !self.pre {
            self.suppress_space = true;
        }
    }

    /// A mark glued to the end of the current word (`[1]`, closing `"`); a space that followed
    /// the word now follows the mark.
    pub(crate) fn attach(&mut self, s: &str) {
        if !self.room(s.len()) {
            return;
        }
        if self.pre {
            self.push_pre_str(s);
            return;
        }
        s.chars().for_each(|c| self.push_word_char(c));
    }

    /// A closing mark (` ]`): drops a pending space before it and glues to the current word.
    pub(crate) fn close(&mut self, s: &str) {
        if !self.room(s.len()) {
            return;
        }
        if self.pre {
            self.push_pre_str(s);
            return;
        }
        self.trail = Gap::None;
        let s = if self.word.is_empty() || self.word.ends_with(' ') {
            s.trim_start_matches(' ')
        } else {
            s
        };
        s.chars().for_each(|c| self.push_word_char(c));
        self.suppress_space = false;
    }

    /// A collapsible space (used where a block boundary meets inline-only content).
    pub(crate) fn space(&mut self) {
        self.text(" ");
    }

    /// End of a block: finish the line.
    pub(crate) fn flush(&mut self) {
        self.commit();
        if !self.line.is_empty() {
            self.push_line();
        }
        self.word_gap = Gap::None;
        self.trail = Gap::None;
        self.suppress_space = false;
    }

    /// `<br>`: finish the line even if it is empty.
    pub(crate) fn line_break(&mut self) {
        self.commit();
        self.push_line();
        self.word_gap = Gap::None;
        self.trail = Gap::None;
        self.suppress_space = false;
    }

    /// Everything as one line (lines joined with a space); used for table cells.
    pub(crate) fn finish_single(&mut self) -> String {
        self.flush();
        let lines = std::mem::take(&mut self.ready);
        lines.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(width: usize, parts: &[&str]) -> Vec<String> {
        let mut i = Inline::new(Some(width), usize::MAX);
        for p in parts {
            i.text(p);
        }
        i.flush();
        i.ready
    }

    #[test]
    fn collapses_and_trims() {
        assert_eq!(wrap(80, &["  a  ", " b\n\tc  "]), ["a b c"]);
        assert_eq!(wrap(80, &["   "]), Vec::<String>::new());
    }

    #[test]
    fn wraps_at_spaces() {
        assert_eq!(wrap(7, &["aaa bbb ccc"]), ["aaa bbb", "ccc"]);
        assert_eq!(wrap(6, &["aaa bbb ccc"]), ["aaa", "bbb", "ccc"]);
    }

    #[test]
    fn long_run_overflows_on_its_own_line() {
        assert_eq!(wrap(5, &["ab cdefghij kl"]), ["ab", "cdefghij", "kl"]);
        // Thai has no spaces between words: no guessing.
        let thai = "ภาษาไทยไม่มีช่องว่างระหว่างคำ";
        assert_eq!(wrap(10, &["ก ", thai, " ข"]), ["ก", thai, "ข"]);
    }

    #[test]
    fn zero_width_space_and_nbsp() {
        assert_eq!(wrap(4, &["abc\u{200B}def"]), ["abc\u{200B}", "def"]);
        assert_eq!(wrap(80, &["abc\u{200B}def"]), ["abc\u{200B}def"]);
        assert_eq!(wrap(4, &["ab\u{A0}cd ef"]), ["ab\u{A0}cd", "ef"]);
    }

    #[test]
    fn wbr_breaks_without_space() {
        let mut i = Inline::new(Some(4), usize::MAX);
        i.text("abc");
        i.wbr();
        i.text("def");
        i.flush();
        assert_eq!(i.ready, ["abc", "def"]);
        let mut i = Inline::new(Some(80), usize::MAX);
        i.text("abc");
        i.wbr();
        i.text("def");
        i.flush();
        assert_eq!(i.ready, ["abcdef"]);
    }

    #[test]
    fn thai_width_counts_columns() {
        // "ที่นั่น" is 3 columns: two copies and a space fit in 7.
        assert_eq!(wrap(7, &["ที่นั่น ที่นั่น"]), ["ที่นั่น ที่นั่น"]);
        assert_eq!(wrap(6, &["ที่นั่น ที่นั่น"]), ["ที่นั่น", "ที่นั่น"]);
    }

    #[test]
    fn marks() {
        let mut i = Inline::new(None, usize::MAX);
        i.text("see ");
        i.text("this ");
        i.attach("[1]");
        i.text("and ");
        i.open("[ ");
        i.text("  Go  ");
        i.close(" ]");
        i.text(" end");
        i.flush();
        assert_eq!(i.ready, ["see this[1] and [ Go ] end"]);
    }

    #[test]
    fn pre_keeps_whitespace() {
        let mut i = Inline::new(Some(3), usize::MAX);
        i.pre = true;
        i.text("  a  b\n\nc\x1B\td");
        i.flush();
        assert_eq!(i.ready, ["  a  b", "", "c\td"]);
    }

    #[test]
    fn controls_are_dropped() {
        assert_eq!(wrap(80, &["a\x1B[2Jb\u{9B}c\x00"]), ["a[2Jbc"]);
    }

    #[test]
    fn limit_sets_overflow() {
        let mut i = Inline::new(None, 8);
        i.text("abcd");
        i.text("efghij");
        assert!(i.overflow);
        i.flush();
        assert_eq!(i.ready, ["abcd"]);
    }
}
