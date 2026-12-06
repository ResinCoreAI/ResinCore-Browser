//! The tokenizer state machine (HTML Standard §13.2.5).
//!
//! Design notes (phase-1 design §6.3):
//!
//! - Every transition is decided on one byte; bytes >= 0x80 are never delimiters, so the
//!   machine never decodes `char`s on the hot path.
//! - Text-like states scan runs of ordinary bytes with a per-state stop table and hand the run
//!   to the sink as a slice of the input chunk. Buffer-like states (names, values, comments)
//!   copy runs into reusable buffers with `push_str`.
//! - There is no lookahead past the current character: multi-character matches (`--`,
//!   `DOCTYPE`, `[CDATA[`, `PUBLIC`, `SYSTEM`, named character references) keep what they
//!   matched in a small buffer, so a chunk may end anywhere.
//! - CR LF and lone CR become LF here; a chunk ending in CR drops a leading LF of the next.

use super::charref;
use super::error::ParseError;
use super::{AttrSpan, Doctype, SinkResult, SourcePos, State, Tag, Token, TokenSink, Tokenizer};
use std::hash::BuildHasher;

/// The text being tokenized and the read position.
pub(super) struct Input<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
    eof: bool,
}

impl<'a> Input<'a> {
    pub(super) fn new(s: &'a str, eof: bool) -> Self {
        Input {
            s,
            b: s.as_bytes(),
            i: 0,
            eof,
        }
    }

    /// `s[from..to]`, or `""` if that is not a valid slice (cannot happen: every index used is
    /// on a code point boundary).
    fn slice(&self, from: usize, to: usize) -> &'a str {
        self.s.get(from..to).unwrap_or("")
    }
}

/// The current input character: its first byte (CR already mapped to LF) and length in bytes.
#[derive(Clone, Copy)]
struct Ch {
    b: u8,
    /// Bytes consumed by this character (2 for CR LF).
    len: u8,
    /// A CR (alone, or CR LF with `len == 2`) normalized to LF. A lone CR at the end of a
    /// chunk drops a leading LF of the next chunk.
    cr: bool,
}

enum Peek {
    Char(Ch),
    Eof,
    More,
}

/// Bytes that need the input-stream check (control characters, noncharacters).
const fn pre_table() -> [bool; 256] {
    let mut t = [false; 256];
    let mut b = 1;
    while b < 0x20 {
        if b != 0x09 && b != 0x0A && b != 0x0C && b != 0x0D {
            t[b] = true;
        }
        b += 1;
    }
    t[0x7F] = true;
    t[0xC2] = true; // U+0080..U+009F
    t[0xEF] = true; // U+FDD0..U+FDEF, U+FFFE, U+FFFF
    t[0xF0] = true; // U+xFFFE / U+xFFFF in planes 1..16
    t[0xF1] = true;
    t[0xF2] = true;
    t[0xF3] = true;
    t[0xF4] = true;
    t
}

const fn stop_table(specials: &[u8]) -> [bool; 256] {
    let mut t = pre_table();
    let mut i = 0;
    while i < specials.len() {
        t[specials[i] as usize] = true;
        i += 1;
    }
    t
}

static PRE: [bool; 256] = pre_table();
static DATA_STOP: [bool; 256] = stop_table(b"<&\r\0");
static RAWTEXT_STOP: [bool; 256] = stop_table(b"<\r\0");
static PLAINTEXT_STOP: [bool; 256] = stop_table(b"\r\0");
static TAG_NAME_STOP: [bool; 256] = stop_table(b"\t\n\x0C />\r\0");
static ATTR_NAME_STOP: [bool; 256] = stop_table(b"\t\n\x0C />=\"'<\r\0");
static DQ_STOP: [bool; 256] = stop_table(b"\"&\r\0");
static SQ_STOP: [bool; 256] = stop_table(b"'&\r\0");
static UNQ_STOP: [bool; 256] = stop_table(b"\t\n\x0C >&\"'<=`\r\0");
static COMMENT_STOP: [bool; 256] = stop_table(b"<-\r\0");
static BOGUS_COMMENT_STOP: [bool; 256] = stop_table(b">\r\0");
static SCRIPT_ESCAPED_STOP: [bool; 256] = stop_table(b"-<\r\0");
static CDATA_STOP: [bool; 256] = stop_table(b"]\r\0");
static PI_DATA_STOP: [bool; 256] = stop_table(b"?>\r");

/// Number of attributes up to which duplicates are found by a linear scan.
const LINEAR_ATTRS: usize = 16;
const EMPTY_SLOT: u32 = u32::MAX;

fn utf8_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0C | b' ')
}

fn is_attr_value_state(s: State) -> bool {
    matches!(
        s,
        State::AttributeValueDoubleQuoted
            | State::AttributeValueSingleQuoted
            | State::AttributeValueUnquoted
    )
}

/// Read the current character, or return from `run` when the chunk is exhausted.
macro_rules! next {
    ($t:ident, $inp:ident, $sink:ident) => {
        match $t.peek::<true, _>($inp, $sink) {
            Peek::Char(c) => Some(c),
            Peek::Eof => None,
            Peek::More => return,
        }
    };
}

/// Like `next!` for states that only look at the character without consuming it in the
/// standard's terms (multi-character matches): the input-stream check is left to the state
/// that consumes it, so parse errors come out in the standard's order.
macro_rules! lookahead {
    ($t:ident, $inp:ident, $sink:ident) => {
        match $t.peek::<false, _>($inp, $sink) {
            Peek::Char(c) => Some(c),
            Peek::Eof => None,
            Peek::More => return,
        }
    };
}

/// Copy a run of ordinary bytes (from the current character up to the next byte in `$stop`)
/// into the buffer `$buf`.
macro_rules! copy_run {
    ($t:ident, $inp:ident, $sink:ident, $c:ident, $stop:expr, $buf:ident) => {{
        if $c.cr {
            $t.$buf.push('\n');
            $t.adv($inp, $c);
        } else {
            let start = $inp.i;
            let end = $t.scan($inp, start, $stop, $sink);
            if end > start {
                $t.$buf.push_str($inp.slice(start, end));
                $inp.i = end;
            } else {
                push_ch(&mut $t.$buf, $inp, $c);
                $t.adv($inp, $c);
            }
        }
    }};
}

/// Append the current character to `buf`.
fn push_ch(buf: &mut String, inp: &Input<'_>, c: Ch) {
    if c.b < 0x80 {
        buf.push(char::from(c.b));
    } else {
        buf.push_str(inp.slice(inp.i, inp.i + usize::from(c.len)));
    }
}

/// Append the current character to `buf`, ASCII-lowercased.
fn push_lower(buf: &mut String, inp: &Input<'_>, c: Ch) {
    if c.b < 0x80 {
        buf.push(char::from(c.b.to_ascii_lowercase()));
    } else {
        buf.push_str(inp.slice(inp.i, inp.i + usize::from(c.len)));
    }
}

/// The current character as a string slice.
fn cur_str<'a>(inp: &Input<'a>, c: Ch) -> &'a str {
    if c.cr {
        "\n"
    } else {
        inp.slice(inp.i, inp.i + usize::from(c.len))
    }
}

impl Tokenizer {
    // ----------------------------------------------------------------------------------------
    // Input and positions
    // ----------------------------------------------------------------------------------------

    #[inline]
    fn peek<const CHECK: bool, S: TokenSink>(&mut self, inp: &mut Input<'_>, sink: &mut S) -> Peek {
        if self.skip_lf {
            match inp.b.get(inp.i) {
                None => return if inp.eof { Peek::Eof } else { Peek::More },
                Some(b'\n') => inp.i += 1,
                Some(_) => {}
            }
            self.skip_lf = false;
        }
        let Some(&b) = inp.b.get(inp.i) else {
            return if inp.eof { Peek::Eof } else { Peek::More };
        };
        if b == b'\r' {
            // CR LF is one LF character two bytes long; a lone CR is an LF.
            let len = if inp.b.get(inp.i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            return Peek::Char(Ch {
                b: b'\n',
                len,
                cr: true,
            });
        }
        let len = utf8_len(b);
        if CHECK && PRE[usize::from(b)] && inp.i >= self.checked {
            self.checked = inp.i + len;
            self.check_char(inp, inp.i, sink);
        }
        Peek::Char(Ch {
            b,
            len: len as u8,
            cr: false,
        })
    }

    /// Consume the current character.
    #[inline]
    fn adv(&mut self, inp: &mut Input<'_>, c: Ch) {
        inp.i += usize::from(c.len);
        if c.cr && c.len == 1 {
            self.skip_lf = true;
        }
    }

    /// Report a control character or noncharacter at byte `j` (input stream preprocessing).
    fn check_char<S: TokenSink>(&mut self, inp: &Input<'_>, j: usize, sink: &mut S) {
        let b = inp.b;
        let at = |k: usize| b.get(j + k).copied().unwrap_or(0);
        let lead = at(0);
        let error = match lead {
            0x00..=0x7F => Some(ParseError::ControlCharacterInInputStream),
            0xC2 if (0x80..=0x9F).contains(&at(1)) => {
                Some(ParseError::ControlCharacterInInputStream)
            }
            0xEF if (at(1) == 0xB7 && (0x90..=0xAF).contains(&at(2)))
                || (at(1) == 0xBF && (at(2) == 0xBE || at(2) == 0xBF)) =>
            {
                Some(ParseError::NoncharacterInInputStream)
            }
            0xF0..=0xF4 => {
                let cp = (u32::from(lead & 0x07) << 18)
                    | (u32::from(at(1) & 0x3F) << 12)
                    | (u32::from(at(2) & 0x3F) << 6)
                    | u32::from(at(3) & 0x3F);
                (cp & 0xFFFE == 0xFFFE).then_some(ParseError::NoncharacterInInputStream)
            }
            _ => None,
        };
        if let Some(e) = error {
            let p = self.pos_at(inp, j);
            sink.parse_error(e, p);
        }
    }

    /// Scan from `from` to the first byte in `stop` that is a delimiter of the state (not just
    /// a byte that needs the input-stream check). Reports input-stream errors on the way.
    #[inline]
    fn scan<S: TokenSink>(
        &mut self,
        inp: &Input<'_>,
        from: usize,
        stop: &[bool; 256],
        sink: &mut S,
    ) -> usize {
        let b = inp.b;
        let mut j = from;
        loop {
            match b
                .get(j..)
                .and_then(|r| r.iter().position(|&x| stop[usize::from(x)]))
            {
                Some(n) => j += n,
                None => return b.len(),
            }
            let x = b.get(j).copied().unwrap_or(0);
            if !PRE[usize::from(x)] {
                return j;
            }
            let len = utf8_len(x);
            if j >= self.checked {
                self.checked = j + len;
                self.check_char(inp, j, sink);
            }
            j += len;
        }
    }

    /// Position of byte `j` of the current chunk. Positions are requested in increasing order;
    /// an earlier index yields the latest computed position.
    pub(super) fn pos_at(&mut self, inp: &Input<'_>, j: usize) -> SourcePos {
        let j = j.min(inp.b.len());
        if j > self.cursor {
            for &x in inp.b.get(self.cursor..j).unwrap_or(&[]) {
                match x {
                    b'\n' => {
                        if !self.cursor_after_cr {
                            self.line = self.line.saturating_add(1);
                            self.column = 1;
                        }
                        self.cursor_after_cr = false;
                    }
                    b'\r' => {
                        self.line = self.line.saturating_add(1);
                        self.column = 1;
                        self.cursor_after_cr = true;
                    }
                    _ => {
                        // Columns count UTF-16 code units, like html5lib and the DOM.
                        if x >= 0xF0 {
                            self.column = self.column.saturating_add(2);
                        } else if x & 0xC0 != 0x80 {
                            self.column = self.column.saturating_add(1);
                        }
                        self.cursor_after_cr = false;
                    }
                }
            }
            self.cursor = j;
        }
        let offset = self.base_offset.saturating_add(self.cursor as u64);
        SourcePos {
            line: self.line,
            column: self.column,
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
        }
    }

    /// Bookkeeping at the end of a chunk.
    pub(super) fn end_chunk(&mut self, inp: &Input<'_>) {
        self.pos_at(inp, inp.b.len());
        self.base_offset = self.base_offset.saturating_add(inp.b.len() as u64);
        self.cursor = 0;
        self.checked = 0;
    }

    fn err<S: TokenSink>(&mut self, inp: &Input<'_>, sink: &mut S, e: ParseError) {
        let p = self.pos_at(inp, inp.i);
        sink.parse_error(e, p);
    }

    // ----------------------------------------------------------------------------------------
    // Emission
    // ----------------------------------------------------------------------------------------

    fn apply(&mut self, r: SinkResult) {
        if let SinkResult::SwitchTo(s) = r {
            self.set_state(s);
        }
    }

    fn emit_str<S: TokenSink>(&mut self, sink: &mut S, s: &str, pos: SourcePos) {
        if !s.is_empty() {
            let r = sink.token(Token::Characters(s), pos);
            self.apply(r);
        }
    }

    /// Emit the current character as a character token and consume it.
    fn emit_cur<S: TokenSink>(&mut self, inp: &mut Input<'_>, sink: &mut S, c: Ch) {
        let p = self.pos_at(inp, inp.i);
        let s = cur_str(inp, c);
        self.adv(inp, c);
        self.emit_str(sink, s, p);
    }

    /// Emit a run of text starting at the current character (a slice of the chunk).
    fn emit_run<S: TokenSink>(
        &mut self,
        inp: &mut Input<'_>,
        sink: &mut S,
        c: Ch,
        stop: &[bool; 256],
    ) {
        let mut start = inp.i;
        let p = self.pos_at(inp, start);
        if c.cr {
            if c.len == 1 {
                self.adv(inp, c);
                self.emit_str(sink, "\n", p);
                return;
            }
            // CR LF: the run starts at the LF.
            start += 1;
        }
        let mut end = self.scan(inp, start, stop, sink);
        if end <= start {
            end = start + usize::from(c.len);
        }
        let s = inp.slice(start, end);
        inp.i = end;
        self.emit_str(sink, s, p);
    }

    /// U+0000 in RCDATA, RAWTEXT, script data, PLAINTEXT: error, emit U+FFFD.
    fn emit_null_replacement<S: TokenSink>(&mut self, inp: &mut Input<'_>, sink: &mut S, c: Ch) {
        let p = self.pos_at(inp, inp.i);
        sink.parse_error(ParseError::UnexpectedNullCharacter, p);
        self.adv(inp, c);
        self.emit_str(sink, "\u{FFFD}", p);
    }

    fn emit_eof<S: TokenSink>(&mut self, inp: &Input<'_>, sink: &mut S) {
        let p = self.pos_at(inp, inp.i);
        let _ = sink.token(Token::Eof, p);
    }

    fn emit_comment<S: TokenSink>(&mut self, sink: &mut S) {
        let r = sink.token(Token::Comment(&self.comment), self.token_pos);
        self.apply(r);
    }

    fn emit_doctype<S: TokenSink>(&mut self, sink: &mut S) {
        let d = Doctype {
            name: self.has_name.then_some(self.doctype_name.as_str()),
            public_id: self.has_public.then_some(self.doctype_public.as_str()),
            system_id: self.has_system.then_some(self.doctype_system.as_str()),
            force_quirks: self.force_quirks,
        };
        let r = sink.token(Token::Doctype(d), self.token_pos);
        self.apply(r);
    }

    fn emit_pi<S: TokenSink>(&mut self, sink: &mut S) {
        let r = sink.token(
            Token::ProcessingInstruction {
                target: &self.temp,
                data: &self.pi_data,
            },
            self.token_pos,
        );
        self.apply(r);
    }

    /// Emit the current tag. `at` is the position of the `>` (for end tag errors).
    fn emit_tag<S: TokenSink>(&mut self, sink: &mut S, at: SourcePos) {
        self.close_attr();
        let tag = Tag {
            name: &self.tag_name,
            self_closing: self.self_closing,
            attrs: &self.attrs,
            buf: &self.attr_buf,
        };
        let r = if self.tag_is_end {
            if !self.attrs.is_empty() {
                sink.parse_error(ParseError::EndTagWithAttributes, at);
            }
            if self.self_closing {
                sink.parse_error(ParseError::EndTagWithTrailingSolidus, at);
            }
            sink.token(Token::EndTag(tag), self.token_pos)
        } else {
            self.last_start_tag.clear();
            self.last_start_tag.push_str(&self.tag_name);
            sink.token(Token::StartTag(tag), self.token_pos)
        };
        self.apply(r);
    }

    /// "Flush code points consumed as a character reference" (the temporary buffer).
    fn flush_temp<S: TokenSink>(&mut self, sink: &mut S) {
        if is_attr_value_state(self.return_state) {
            self.attr_buf.push_str(&self.temp);
        } else if !self.temp.is_empty() {
            let r = sink.token(Token::Characters(&self.temp), self.charref_pos);
            self.apply(r);
        }
    }

    /// Emit `</` and the temporary buffer (an end tag that was not appropriate).
    fn emit_end_tag_fallback<S: TokenSink>(&mut self, sink: &mut S) {
        let p = self.token_pos;
        self.emit_str(sink, "</", p);
        if !self.temp.is_empty() {
            let r = sink.token(Token::Characters(&self.temp), p);
            self.apply(r);
        }
    }

    // ----------------------------------------------------------------------------------------
    // Tags and attributes
    // ----------------------------------------------------------------------------------------

    fn new_tag(&mut self, end: bool) {
        self.tag_name.clear();
        self.tag_is_end = end;
        self.self_closing = false;
        self.attr_buf.clear();
        self.attrs.clear();
        self.attr_open = false;
        self.attr_dropped = false;
        self.attr_table_len = 0;
    }

    fn start_attr(&mut self) {
        self.close_attr();
        let n = u32::try_from(self.attr_buf.len()).unwrap_or(u32::MAX);
        self.attrs.push(AttrSpan {
            name_start: n,
            name_end: n,
            value_end: n,
        });
        self.attr_open = true;
        self.attr_dropped = false;
    }

    /// The attribute name is complete: record it and drop it if it is a duplicate.
    fn end_attr_name<S: TokenSink>(&mut self, inp: &Input<'_>, sink: &mut S) {
        if !self.attr_open {
            return;
        }
        let ne = u32::try_from(self.attr_buf.len()).unwrap_or(u32::MAX);
        if let Some(last) = self.attrs.last_mut() {
            last.name_end = ne;
            last.value_end = ne;
        }
        if self.is_duplicate() {
            self.err(inp, sink, ParseError::DuplicateAttribute);
            self.attr_dropped = true;
        }
    }

    /// The attribute (name and value) is complete.
    fn close_attr(&mut self) {
        if !self.attr_open {
            return;
        }
        self.attr_open = false;
        if self.attr_dropped {
            self.attr_dropped = false;
            if let Some(last) = self.attrs.pop() {
                self.attr_buf.truncate(last.name_start as usize);
            }
        } else if let Some(last) = self.attrs.last_mut() {
            last.value_end = u32::try_from(self.attr_buf.len()).unwrap_or(u32::MAX);
        }
    }

    /// Whether the last attribute's name equals an earlier attribute's name. Linear for few
    /// attributes; an open-addressing table (keyed by a randomly seeded hash) beyond that, so
    /// the check never becomes quadratic.
    fn is_duplicate(&mut self) -> bool {
        let n = self.attrs.len();
        if n < 2 {
            return false;
        }
        let prev = n - 1;
        let buf = self.attr_buf.as_str();
        let name_of = |s: &AttrSpan| buf.get(s.name_start as usize..s.name_end as usize);
        let Some(cur) = self.attrs.get(prev).and_then(name_of) else {
            return false;
        };
        if prev <= LINEAR_ATTRS {
            return self.attrs[..prev].iter().any(|s| name_of(s) == Some(cur));
        }
        // Bring the table up to date with attrs[..prev].
        if self.attr_table_len > prev {
            self.attr_table_len = 0;
        }
        let needed = (prev * 2).next_power_of_two().max(64);
        if self.attr_table.len() < needed || self.attr_table_len == 0 {
            self.attr_table.clear();
            self.attr_table
                .resize(needed.max(self.attr_table.len()), EMPTY_SLOT);
            self.attr_table_len = 0;
        }
        let mask = self.attr_table.len() - 1;
        while self.attr_table_len < prev {
            let idx = self.attr_table_len;
            if let Some(name) = self.attrs.get(idx).and_then(name_of) {
                let mut slot = (self.hasher.hash_one(name) as usize) & mask;
                while self.attr_table[slot] != EMPTY_SLOT {
                    slot = (slot + 1) & mask;
                }
                self.attr_table[slot] = idx as u32;
            }
            self.attr_table_len += 1;
        }
        let mut slot = (self.hasher.hash_one(cur) as usize) & mask;
        loop {
            let v = self.attr_table[slot];
            if v == EMPTY_SLOT {
                return false;
            }
            if self.attrs.get(v as usize).and_then(name_of) == Some(cur) {
                return true;
            }
            slot = (slot + 1) & mask;
        }
    }

    // ----------------------------------------------------------------------------------------
    // Other token helpers
    // ----------------------------------------------------------------------------------------

    fn new_comment(&mut self) {
        self.comment.clear();
    }

    fn new_doctype(&mut self) {
        self.doctype_name.clear();
        self.doctype_public.clear();
        self.doctype_system.clear();
        self.has_name = false;
        self.has_public = false;
        self.has_system = false;
        self.force_quirks = false;
    }

    /// "Convert the temporary buffer to a comment".
    fn temp_to_comment(&mut self) {
        self.comment.clear();
        self.comment.push('?');
        self.comment.push_str(&self.temp);
    }

    pub(super) fn start_named_ref(&mut self) {
        let (lo, hi) = charref::full_range();
        self.nref_lo = lo;
        self.nref_hi = hi;
        self.nref_best = None;
    }

    /// End of a named character reference: `next` is the character after the consumed ones
    /// (not consumed; `None` at end of input).
    fn resolve_named_ref<S: TokenSink>(&mut self, sink: &mut S, next: Option<u8>) {
        let Some((mlen, idx)) = self.nref_best else {
            self.flush_temp(sink);
            self.state = State::AmbiguousAmpersand;
            return;
        };
        let mlen = usize::from(mlen);
        let semicolon = charref::ends_with_semicolon(idx);
        let after = self.temp.as_bytes().get(1 + mlen).copied().or(next);
        let in_attr = is_attr_value_state(self.return_state);
        self.state = self.return_state;
        if in_attr && !semicolon && after.is_some_and(|b| b == b'=' || b.is_ascii_alphanumeric()) {
            self.flush_temp(sink);
            return;
        }
        if !semicolon {
            sink.parse_error(
                ParseError::MissingSemicolonAfterCharacterReference,
                self.nref_best_pos,
            );
        }
        let value = charref::value(idx);
        if in_attr {
            self.attr_buf.push_str(value);
            self.attr_buf
                .push_str(self.temp.get(1 + mlen..).unwrap_or(""));
        } else {
            let p = self.charref_pos;
            self.emit_str(sink, value, p);
            if let Some(rest) = self.temp.get(1 + mlen..).filter(|r| !r.is_empty()) {
                let r = sink.token(Token::Characters(rest), self.nref_best_pos);
                self.apply(r);
            }
        }
    }

    // ----------------------------------------------------------------------------------------
    // The state machine
    // ----------------------------------------------------------------------------------------

    /// Run until the input is exhausted (or, at end of input, until `Eof` was emitted).
    pub(super) fn run<S: TokenSink>(&mut self, inp: &mut Input<'_>, sink: &mut S) {
        use ParseError as E;
        use State as St;
        loop {
            match self.state {
                // §13.2.5.1
                St::Data => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'&' => {
                            self.charref_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.return_state = St::Data;
                            self.state = St::CharacterReference;
                        }
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::TagOpen;
                        }
                        0 => {
                            let p = self.pos_at(inp, inp.i);
                            sink.parse_error(E::UnexpectedNullCharacter, p);
                            self.adv(inp, c);
                            let r = sink.token(Token::NullCharacter, p);
                            self.apply(r);
                        }
                        _ => self.emit_run(inp, sink, c, &DATA_STOP),
                    }
                }
                // §13.2.5.2
                St::Rcdata => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'&' => {
                            self.charref_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.return_state = St::Rcdata;
                            self.state = St::CharacterReference;
                        }
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::RcdataLessThanSign;
                        }
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &DATA_STOP),
                    }
                }
                // §13.2.5.3
                St::Rawtext => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::RawtextLessThanSign;
                        }
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &RAWTEXT_STOP),
                    }
                }
                // §13.2.5.4
                St::ScriptData => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::ScriptDataLessThanSign;
                        }
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &RAWTEXT_STOP),
                    }
                }
                // §13.2.5.5
                St::Plaintext => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &PLAINTEXT_STOP),
                    }
                }
                // §13.2.5.6
                St::TagOpen => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofBeforeTagName);
                        let p = self.token_pos;
                        self.emit_str(sink, "<", p);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'!' => {
                            self.adv(inp, c);
                            self.lookahead.clear();
                            self.state = St::MarkupDeclarationOpen;
                        }
                        b'/' => {
                            self.adv(inp, c);
                            self.state = St::EndTagOpen;
                        }
                        b'A'..=b'Z' | b'a'..=b'z' => {
                            self.new_tag(false);
                            self.state = St::TagName;
                        }
                        b'?' if self.processing_instructions => {
                            self.adv(inp, c);
                            self.temp.clear();
                            self.state = St::ProcessingInstructionOpen;
                        }
                        b'?' => {
                            self.err(inp, sink, E::UnexpectedQuestionMarkInsteadOfTagName);
                            self.new_comment();
                            self.state = St::BogusComment;
                        }
                        _ => {
                            self.err(inp, sink, E::InvalidFirstCharacterOfTagName);
                            self.state = St::Data;
                            let p = self.token_pos;
                            self.emit_str(sink, "<", p);
                        }
                    }
                }
                // §13.2.5.7
                St::EndTagOpen => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofBeforeTagName);
                        let p = self.token_pos;
                        self.emit_str(sink, "</", p);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'A'..=b'Z' | b'a'..=b'z' => {
                            self.new_tag(true);
                            self.state = St::TagName;
                        }
                        b'>' => {
                            self.err(inp, sink, E::MissingEndTagName);
                            self.adv(inp, c);
                            self.state = St::Data;
                        }
                        _ => {
                            self.err(inp, sink, E::InvalidFirstCharacterOfTagName);
                            self.new_comment();
                            self.state = St::BogusComment;
                        }
                    }
                }
                // §13.2.5.8
                St::TagName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeName;
                        }
                        b'/' => {
                            self.adv(inp, c);
                            self.state = St::SelfClosingStartTag;
                        }
                        b'>' => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.tag_name.push('\u{FFFD}');
                        }
                        _ => {
                            let from = self.tag_name.len();
                            copy_run!(self, inp, sink, c, &TAG_NAME_STOP, tag_name);
                            if let Some(seg) = self.tag_name.get_mut(from..) {
                                seg.make_ascii_lowercase();
                            }
                        }
                    }
                }
                // §13.2.5.9, §13.2.5.12
                St::RcdataLessThanSign | St::RawtextLessThanSign => {
                    let text = if self.state == St::RcdataLessThanSign {
                        St::Rcdata
                    } else {
                        St::Rawtext
                    };
                    let c = next!(self, inp, sink);
                    if let Some(c) = c.filter(|c| c.b == b'/') {
                        self.temp.clear();
                        self.adv(inp, c);
                        self.state = if text == St::Rcdata {
                            St::RcdataEndTagOpen
                        } else {
                            St::RawtextEndTagOpen
                        };
                    } else {
                        self.state = text;
                        let p = self.token_pos;
                        self.emit_str(sink, "<", p);
                    }
                }
                // §13.2.5.10, §13.2.5.13, §13.2.5.16, §13.2.5.24
                St::RcdataEndTagOpen
                | St::RawtextEndTagOpen
                | St::ScriptDataEndTagOpen
                | St::ScriptDataEscapedEndTagOpen => {
                    let (text, name_state) = match self.state {
                        St::RcdataEndTagOpen => (St::Rcdata, St::RcdataEndTagName),
                        St::RawtextEndTagOpen => (St::Rawtext, St::RawtextEndTagName),
                        St::ScriptDataEndTagOpen => (St::ScriptData, St::ScriptDataEndTagName),
                        _ => (St::ScriptDataEscaped, St::ScriptDataEscapedEndTagName),
                    };
                    let c = next!(self, inp, sink);
                    if c.is_some_and(|c| c.b.is_ascii_alphabetic()) {
                        self.new_tag(true);
                        self.state = name_state;
                    } else {
                        self.state = text;
                        let p = self.token_pos;
                        self.emit_str(sink, "</", p);
                    }
                }
                // §13.2.5.11, §13.2.5.14, §13.2.5.17, §13.2.5.25
                St::RcdataEndTagName
                | St::RawtextEndTagName
                | St::ScriptDataEndTagName
                | St::ScriptDataEscapedEndTagName => {
                    let text = match self.state {
                        St::RcdataEndTagName => St::Rcdata,
                        St::RawtextEndTagName => St::Rawtext,
                        St::ScriptDataEndTagName => St::ScriptData,
                        _ => St::ScriptDataEscaped,
                    };
                    let c = next!(self, inp, sink);
                    let appropriate = self.tag_name == self.last_start_tag;
                    match c {
                        Some(c) if is_ws(c.b) && appropriate => {
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeName;
                        }
                        Some(c) if c.b == b'/' && appropriate => {
                            self.adv(inp, c);
                            self.state = St::SelfClosingStartTag;
                        }
                        Some(c) if c.b == b'>' && appropriate => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        Some(c) if c.b.is_ascii_alphabetic() => {
                            self.tag_name.push(char::from(c.b.to_ascii_lowercase()));
                            self.temp.push(char::from(c.b));
                            self.adv(inp, c);
                        }
                        _ => {
                            self.state = text;
                            self.emit_end_tag_fallback(sink);
                        }
                    }
                }
                // §13.2.5.15
                St::ScriptDataLessThanSign => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'/' => {
                            self.temp.clear();
                            self.adv(inp, c);
                            self.state = St::ScriptDataEndTagOpen;
                        }
                        Some(c) if c.b == b'!' => {
                            self.adv(inp, c);
                            self.state = St::ScriptDataEscapeStart;
                            let p = self.token_pos;
                            self.emit_str(sink, "<!", p);
                        }
                        _ => {
                            self.state = St::ScriptData;
                            let p = self.token_pos;
                            self.emit_str(sink, "<", p);
                        }
                    }
                }
                // §13.2.5.18, §13.2.5.19
                St::ScriptDataEscapeStart | St::ScriptDataEscapeStartDash => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'-' => {
                            self.state = if self.state == St::ScriptDataEscapeStart {
                                St::ScriptDataEscapeStartDash
                            } else {
                                St::ScriptDataEscapedDashDash
                            };
                            self.emit_cur(inp, sink, c);
                        }
                        _ => self.state = St::ScriptData,
                    }
                }
                // §13.2.5.20
                St::ScriptDataEscaped => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInScriptHtmlCommentLikeText);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.state = St::ScriptDataEscapedDash;
                            self.emit_cur(inp, sink, c);
                        }
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::ScriptDataEscapedLessThanSign;
                        }
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &SCRIPT_ESCAPED_STOP),
                    }
                }
                // §13.2.5.21, §13.2.5.22
                St::ScriptDataEscapedDash | St::ScriptDataEscapedDashDash => {
                    let dashdash = self.state == St::ScriptDataEscapedDashDash;
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInScriptHtmlCommentLikeText);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.state = St::ScriptDataEscapedDashDash;
                            self.emit_cur(inp, sink, c);
                        }
                        b'<' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::ScriptDataEscapedLessThanSign;
                        }
                        b'>' if dashdash => {
                            self.state = St::ScriptData;
                            self.emit_cur(inp, sink, c);
                        }
                        0 => {
                            self.state = St::ScriptDataEscaped;
                            self.emit_null_replacement(inp, sink, c);
                        }
                        _ => {
                            self.state = St::ScriptDataEscaped;
                            self.emit_cur(inp, sink, c);
                        }
                    }
                }
                // §13.2.5.23
                St::ScriptDataEscapedLessThanSign => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'/' => {
                            self.temp.clear();
                            self.adv(inp, c);
                            self.state = St::ScriptDataEscapedEndTagOpen;
                        }
                        Some(c) if c.b.is_ascii_alphabetic() => {
                            self.temp.clear();
                            self.state = St::ScriptDataDoubleEscapeStart;
                            let p = self.token_pos;
                            self.emit_str(sink, "<", p);
                        }
                        _ => {
                            self.state = St::ScriptDataEscaped;
                            let p = self.token_pos;
                            self.emit_str(sink, "<", p);
                        }
                    }
                }
                // §13.2.5.26, §13.2.5.31
                St::ScriptDataDoubleEscapeStart | St::ScriptDataDoubleEscapeEnd => {
                    let start = self.state == St::ScriptDataDoubleEscapeStart;
                    let (outside, inside) = if start {
                        (St::ScriptDataEscaped, St::ScriptDataDoubleEscaped)
                    } else {
                        (St::ScriptDataDoubleEscaped, St::ScriptDataEscaped)
                    };
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if is_ws(c.b) || c.b == b'/' || c.b == b'>' => {
                            self.state = if self.temp == "script" {
                                inside
                            } else {
                                outside
                            };
                            self.emit_cur(inp, sink, c);
                        }
                        Some(c) if c.b.is_ascii_alphabetic() => {
                            self.temp.push(char::from(c.b.to_ascii_lowercase()));
                            self.emit_cur(inp, sink, c);
                        }
                        _ => self.state = outside,
                    }
                }
                // §13.2.5.27
                St::ScriptDataDoubleEscaped => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInScriptHtmlCommentLikeText);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.state = St::ScriptDataDoubleEscapedDash;
                            self.emit_cur(inp, sink, c);
                        }
                        b'<' => {
                            self.state = St::ScriptDataDoubleEscapedLessThanSign;
                            self.emit_cur(inp, sink, c);
                        }
                        0 => self.emit_null_replacement(inp, sink, c),
                        _ => self.emit_run(inp, sink, c, &SCRIPT_ESCAPED_STOP),
                    }
                }
                // §13.2.5.28, §13.2.5.29
                St::ScriptDataDoubleEscapedDash | St::ScriptDataDoubleEscapedDashDash => {
                    let dashdash = self.state == St::ScriptDataDoubleEscapedDashDash;
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInScriptHtmlCommentLikeText);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.state = St::ScriptDataDoubleEscapedDashDash;
                            self.emit_cur(inp, sink, c);
                        }
                        b'<' => {
                            self.state = St::ScriptDataDoubleEscapedLessThanSign;
                            self.emit_cur(inp, sink, c);
                        }
                        b'>' if dashdash => {
                            self.state = St::ScriptData;
                            self.emit_cur(inp, sink, c);
                        }
                        0 => {
                            self.state = St::ScriptDataDoubleEscaped;
                            self.emit_null_replacement(inp, sink, c);
                        }
                        _ => {
                            self.state = St::ScriptDataDoubleEscaped;
                            self.emit_cur(inp, sink, c);
                        }
                    }
                }
                // §13.2.5.30
                St::ScriptDataDoubleEscapedLessThanSign => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'/' => {
                            self.temp.clear();
                            self.state = St::ScriptDataDoubleEscapeEnd;
                            self.emit_cur(inp, sink, c);
                        }
                        _ => self.state = St::ScriptDataDoubleEscaped,
                    }
                }
                // §13.2.5.32
                St::BeforeAttributeName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.state = St::AfterAttributeName;
                        continue;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        b'/' | b'>' => self.state = St::AfterAttributeName,
                        b'=' => {
                            self.err(inp, sink, E::UnexpectedEqualsSignBeforeAttributeName);
                            self.start_attr();
                            self.attr_buf.push('=');
                            self.adv(inp, c);
                            self.state = St::AttributeName;
                        }
                        _ => {
                            self.start_attr();
                            self.state = St::AttributeName;
                        }
                    }
                }
                // §13.2.5.33
                St::AttributeName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.end_attr_name(inp, sink);
                        self.state = St::AfterAttributeName;
                        continue;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' | b'/' | b'>' => {
                            self.end_attr_name(inp, sink);
                            self.state = St::AfterAttributeName;
                        }
                        b'=' => {
                            self.end_attr_name(inp, sink);
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeValue;
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.attr_buf.push('\u{FFFD}');
                        }
                        b'"' | b'\'' | b'<' => {
                            self.err(inp, sink, E::UnexpectedCharacterInAttributeName);
                            self.attr_buf.push(char::from(c.b));
                            self.adv(inp, c);
                        }
                        _ => {
                            let from = self.attr_buf.len();
                            copy_run!(self, inp, sink, c, &ATTR_NAME_STOP, attr_buf);
                            if let Some(seg) = self.attr_buf.get_mut(from..) {
                                seg.make_ascii_lowercase();
                            }
                        }
                    }
                }
                // §13.2.5.34
                St::AfterAttributeName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        b'/' => {
                            self.adv(inp, c);
                            self.state = St::SelfClosingStartTag;
                        }
                        b'=' => {
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeValue;
                        }
                        b'>' => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        _ => {
                            self.start_attr();
                            self.state = St::AttributeName;
                        }
                    }
                }
                // §13.2.5.35
                St::BeforeAttributeValue => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.state = St::AttributeValueUnquoted;
                        continue;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        b'"' => {
                            self.adv(inp, c);
                            self.state = St::AttributeValueDoubleQuoted;
                        }
                        b'\'' => {
                            self.adv(inp, c);
                            self.state = St::AttributeValueSingleQuoted;
                        }
                        b'>' => {
                            self.err(inp, sink, E::MissingAttributeValue);
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        _ => self.state = St::AttributeValueUnquoted,
                    }
                }
                // §13.2.5.36, §13.2.5.37
                St::AttributeValueDoubleQuoted | St::AttributeValueSingleQuoted => {
                    let (quote, stop) = if self.state == St::AttributeValueDoubleQuoted {
                        (b'"', &DQ_STOP)
                    } else {
                        (b'\'', &SQ_STOP)
                    };
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'&' => {
                            self.charref_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.return_state = self.state;
                            self.state = St::CharacterReference;
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.attr_buf.push('\u{FFFD}');
                        }
                        b if b == quote => {
                            self.adv(inp, c);
                            self.state = St::AfterAttributeValueQuoted;
                        }
                        _ => copy_run!(self, inp, sink, c, stop, attr_buf),
                    }
                }
                // §13.2.5.38
                St::AttributeValueUnquoted => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeName;
                        }
                        b'&' => {
                            self.charref_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.return_state = St::AttributeValueUnquoted;
                            self.state = St::CharacterReference;
                        }
                        b'>' => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.attr_buf.push('\u{FFFD}');
                        }
                        b'"' | b'\'' | b'<' | b'=' | b'`' => {
                            self.err(inp, sink, E::UnexpectedCharacterInUnquotedAttributeValue);
                            self.attr_buf.push(char::from(c.b));
                            self.adv(inp, c);
                        }
                        _ => copy_run!(self, inp, sink, c, &UNQ_STOP, attr_buf),
                    }
                }
                // §13.2.5.39
                St::AfterAttributeValueQuoted => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::BeforeAttributeName;
                        }
                        b'/' => {
                            self.adv(inp, c);
                            self.state = St::SelfClosingStartTag;
                        }
                        b'>' => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_tag(sink, p);
                        }
                        _ => {
                            self.err(inp, sink, E::MissingWhitespaceBetweenAttributes);
                            self.state = St::BeforeAttributeName;
                        }
                    }
                }
                // §13.2.5.40
                St::SelfClosingStartTag => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInTag);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    if c.b == b'>' {
                        self.self_closing = true;
                        let p = self.pos_at(inp, inp.i);
                        self.adv(inp, c);
                        self.state = St::Data;
                        self.emit_tag(sink, p);
                    } else {
                        self.err(inp, sink, E::UnexpectedSolidusInTag);
                        self.state = St::BeforeAttributeName;
                    }
                }
                // §13.2.5.41
                St::BogusComment => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_comment(sink);
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.comment.push('\u{FFFD}');
                        }
                        _ => copy_run!(self, inp, sink, c, &BOGUS_COMMENT_STOP, comment),
                    }
                }
                // §13.2.5.42
                St::MarkupDeclarationOpen => {
                    // The first character is checked like a consumed one, later ones are not
                    // (the order the html5lib tests expect for input-stream errors).
                    let c = if self.lookahead.is_empty() {
                        next!(self, inp, sink)
                    } else {
                        lookahead!(self, inp, sink)
                    };
                    if self.lookahead.is_empty() {
                        self.charref_pos = self.pos_at(inp, inp.i);
                    }
                    let first = self
                        .lookahead
                        .as_bytes()
                        .first()
                        .copied()
                        .or(c.map(|c| c.b))
                        .unwrap_or(0);
                    let (target, fold): (&[u8], bool) = match first {
                        b'-' => (b"--", false),
                        b'D' | b'd' => (b"DOCTYPE", true),
                        b'[' => (b"[CDATA[", false),
                        _ => (b"", false),
                    };
                    let k = self.lookahead.len();
                    let matched = match (c, target.get(k)) {
                        (Some(c), Some(&t)) => {
                            if fold {
                                c.b.to_ascii_uppercase() == t
                            } else {
                                c.b == t
                            }
                        }
                        _ => false,
                    };
                    match c {
                        Some(c) if matched => {
                            self.lookahead.push(char::from(c.b));
                            let last_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            if self.lookahead.len() == target.len() {
                                self.lookahead.clear();
                                match first {
                                    b'-' => {
                                        self.new_comment();
                                        self.state = St::CommentStart;
                                    }
                                    b'[' => {
                                        if sink.in_html_namespace() {
                                            sink.parse_error(E::CdataInHtmlContent, last_pos);
                                            self.comment.clear();
                                            self.comment.push_str("[CDATA[");
                                            self.state = St::BogusComment;
                                        } else {
                                            self.state = St::CdataSection;
                                        }
                                    }
                                    _ => {
                                        self.new_doctype();
                                        self.state = St::Doctype;
                                    }
                                }
                            }
                        }
                        _ => {
                            let p = self.charref_pos;
                            sink.parse_error(E::IncorrectlyOpenedComment, p);
                            self.comment.clear();
                            self.comment.push_str(&self.lookahead);
                            self.lookahead.clear();
                            self.state = St::BogusComment;
                        }
                    }
                }
                // §13.2.5.43
                St::CommentStart => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.state = St::Comment;
                        continue;
                    };
                    match c.b {
                        b'-' => {
                            self.adv(inp, c);
                            self.state = St::CommentStartDash;
                        }
                        b'>' => {
                            self.err(inp, sink, E::AbruptClosingOfEmptyComment);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_comment(sink);
                        }
                        _ => self.state = St::Comment,
                    }
                }
                // §13.2.5.44
                St::CommentStartDash => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.adv(inp, c);
                            self.state = St::CommentEnd;
                        }
                        b'>' => {
                            self.err(inp, sink, E::AbruptClosingOfEmptyComment);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_comment(sink);
                        }
                        _ => {
                            self.comment.push('-');
                            self.state = St::Comment;
                        }
                    }
                }
                // §13.2.5.45
                St::Comment => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'<' => {
                            self.comment.push('<');
                            self.adv(inp, c);
                            self.state = St::CommentLessThanSign;
                        }
                        b'-' => {
                            self.adv(inp, c);
                            self.state = St::CommentEndDash;
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                            self.comment.push('\u{FFFD}');
                        }
                        _ => copy_run!(self, inp, sink, c, &COMMENT_STOP, comment),
                    }
                }
                // §13.2.5.46
                St::CommentLessThanSign => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'!' => {
                            self.comment.push('!');
                            self.adv(inp, c);
                            self.state = St::CommentLessThanSignBang;
                        }
                        Some(c) if c.b == b'<' => {
                            self.comment.push('<');
                            self.adv(inp, c);
                        }
                        _ => self.state = St::Comment,
                    }
                }
                // §13.2.5.47
                St::CommentLessThanSignBang => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'-' => {
                            self.adv(inp, c);
                            self.state = St::CommentLessThanSignBangDash;
                        }
                        _ => self.state = St::Comment,
                    }
                }
                // §13.2.5.48
                St::CommentLessThanSignBangDash => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'-' => {
                            self.adv(inp, c);
                            self.state = St::CommentLessThanSignBangDashDash;
                        }
                        _ => self.state = St::CommentEndDash,
                    }
                }
                // §13.2.5.49
                St::CommentLessThanSignBangDashDash => {
                    let c = next!(self, inp, sink);
                    if c.is_some_and(|c| c.b != b'>') {
                        self.err(inp, sink, E::NestedComment);
                    }
                    self.state = St::CommentEnd;
                }
                // §13.2.5.50
                St::CommentEndDash => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    if c.b == b'-' {
                        self.adv(inp, c);
                        self.state = St::CommentEnd;
                    } else {
                        self.comment.push('-');
                        self.state = St::Comment;
                    }
                }
                // §13.2.5.51
                St::CommentEnd => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_comment(sink);
                        }
                        b'!' => {
                            self.adv(inp, c);
                            self.state = St::CommentEndBang;
                        }
                        b'-' => {
                            self.comment.push('-');
                            self.adv(inp, c);
                        }
                        _ => {
                            self.comment.push_str("--");
                            self.state = St::Comment;
                        }
                    }
                }
                // §13.2.5.52
                St::CommentEndBang => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'-' => {
                            self.comment.push_str("--!");
                            self.adv(inp, c);
                            self.state = St::CommentEndDash;
                        }
                        b'>' => {
                            self.err(inp, sink, E::IncorrectlyClosedComment);
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_comment(sink);
                        }
                        _ => {
                            self.comment.push_str("--!");
                            self.state = St::Comment;
                        }
                    }
                }
                // §13.2.5.53
                St::Doctype => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.new_doctype();
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::BeforeDoctypeName;
                        }
                        b'>' => self.state = St::BeforeDoctypeName,
                        _ => {
                            self.err(inp, sink, E::MissingWhitespaceBeforeDoctypeName);
                            self.state = St::BeforeDoctypeName;
                        }
                    }
                }
                // §13.2.5.54
                St::BeforeDoctypeName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.new_doctype();
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.new_doctype();
                            self.has_name = true;
                            self.doctype_name.push('\u{FFFD}');
                            self.adv(inp, c);
                            self.state = St::DoctypeName;
                        }
                        b'>' => {
                            self.err(inp, sink, E::MissingDoctypeName);
                            self.new_doctype();
                            self.force_quirks = true;
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        _ => {
                            self.new_doctype();
                            self.has_name = true;
                            push_lower(&mut self.doctype_name, inp, c);
                            self.adv(inp, c);
                            self.state = St::DoctypeName;
                        }
                    }
                }
                // §13.2.5.55
                St::DoctypeName => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::AfterDoctypeName;
                        }
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.doctype_name.push('\u{FFFD}');
                            self.adv(inp, c);
                        }
                        _ => {
                            push_lower(&mut self.doctype_name, inp, c);
                            self.adv(inp, c);
                        }
                    }
                }
                // §13.2.5.56
                St::AfterDoctypeName => {
                    let c = if self.lookahead.is_empty() {
                        next!(self, inp, sink)
                    } else {
                        lookahead!(self, inp, sink)
                    };
                    if self.lookahead.is_empty() {
                        let Some(c) = c else {
                            self.err(inp, sink, E::EofInDoctype);
                            self.force_quirks = true;
                            self.emit_doctype(sink);
                            self.emit_eof(inp, sink);
                            return;
                        };
                        match c.b {
                            b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                            b'>' => {
                                self.adv(inp, c);
                                self.state = St::Data;
                                self.emit_doctype(sink);
                            }
                            b'P' | b'p' | b'S' | b's' => {
                                self.charref_pos = self.pos_at(inp, inp.i);
                                self.lookahead.push(char::from(c.b));
                                self.adv(inp, c);
                            }
                            _ => {
                                self.err(inp, sink, E::InvalidCharacterSequenceAfterDoctypeName);
                                self.force_quirks = true;
                                self.state = St::BogusDoctype;
                            }
                        }
                    } else {
                        let public = matches!(self.lookahead.as_bytes().first(), Some(b'P' | b'p'));
                        let target: &[u8] = if public { b"PUBLIC" } else { b"SYSTEM" };
                        let k = self.lookahead.len();
                        match c {
                            Some(c) if target.get(k) == Some(&c.b.to_ascii_uppercase()) => {
                                self.lookahead.push(char::from(c.b));
                                self.adv(inp, c);
                                if self.lookahead.len() == target.len() {
                                    self.lookahead.clear();
                                    self.state = if public {
                                        St::AfterDoctypePublicKeyword
                                    } else {
                                        St::AfterDoctypeSystemKeyword
                                    };
                                }
                            }
                            _ => {
                                let p = self.charref_pos;
                                sink.parse_error(E::InvalidCharacterSequenceAfterDoctypeName, p);
                                self.force_quirks = true;
                                self.lookahead.clear();
                                self.state = St::BogusDoctype;
                            }
                        }
                    }
                }
                // §13.2.5.57, §13.2.5.63
                St::AfterDoctypePublicKeyword | St::AfterDoctypeSystemKeyword => {
                    let public = self.state == St::AfterDoctypePublicKeyword;
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = if public {
                                St::BeforeDoctypePublicIdentifier
                            } else {
                                St::BeforeDoctypeSystemIdentifier
                            };
                        }
                        b'"' | b'\'' => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::MissingWhitespaceAfterDoctypePublicKeyword
                                } else {
                                    E::MissingWhitespaceAfterDoctypeSystemKeyword
                                },
                            );
                            self.start_doctype_id(public, c.b);
                            self.adv(inp, c);
                        }
                        b'>' => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::MissingDoctypePublicIdentifier
                                } else {
                                    E::MissingDoctypeSystemIdentifier
                                },
                            );
                            self.force_quirks = true;
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        _ => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::MissingQuoteBeforeDoctypePublicIdentifier
                                } else {
                                    E::MissingQuoteBeforeDoctypeSystemIdentifier
                                },
                            );
                            self.force_quirks = true;
                            self.state = St::BogusDoctype;
                        }
                    }
                }
                // §13.2.5.58, §13.2.5.64
                St::BeforeDoctypePublicIdentifier | St::BeforeDoctypeSystemIdentifier => {
                    let public = self.state == St::BeforeDoctypePublicIdentifier;
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        b'"' | b'\'' => {
                            self.start_doctype_id(public, c.b);
                            self.adv(inp, c);
                        }
                        b'>' => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::MissingDoctypePublicIdentifier
                                } else {
                                    E::MissingDoctypeSystemIdentifier
                                },
                            );
                            self.force_quirks = true;
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        _ => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::MissingQuoteBeforeDoctypePublicIdentifier
                                } else {
                                    E::MissingQuoteBeforeDoctypeSystemIdentifier
                                },
                            );
                            self.force_quirks = true;
                            self.state = St::BogusDoctype;
                        }
                    }
                }
                // §13.2.5.59, §13.2.5.60, §13.2.5.65, §13.2.5.66
                St::DoctypePublicIdentifierDoubleQuoted
                | St::DoctypePublicIdentifierSingleQuoted
                | St::DoctypeSystemIdentifierDoubleQuoted
                | St::DoctypeSystemIdentifierSingleQuoted => {
                    let (public, quote) = match self.state {
                        St::DoctypePublicIdentifierDoubleQuoted => (true, b'"'),
                        St::DoctypePublicIdentifierSingleQuoted => (true, b'\''),
                        St::DoctypeSystemIdentifierDoubleQuoted => (false, b'"'),
                        _ => (false, b'\''),
                    };
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    let buf = if public {
                        &mut self.doctype_public
                    } else {
                        &mut self.doctype_system
                    };
                    match c.b {
                        b if b == quote => {
                            self.adv(inp, c);
                            self.state = if public {
                                St::AfterDoctypePublicIdentifier
                            } else {
                                St::AfterDoctypeSystemIdentifier
                            };
                        }
                        0 => {
                            buf.push('\u{FFFD}');
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                        }
                        b'>' => {
                            self.err(
                                inp,
                                sink,
                                if public {
                                    E::AbruptDoctypePublicIdentifier
                                } else {
                                    E::AbruptDoctypeSystemIdentifier
                                },
                            );
                            self.force_quirks = true;
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        _ => {
                            push_ch(buf, inp, c);
                            self.adv(inp, c);
                        }
                    }
                }
                // §13.2.5.61, §13.2.5.62
                St::AfterDoctypePublicIdentifier | St::BetweenDoctypePublicAndSystemIdentifiers => {
                    let after = self.state == St::AfterDoctypePublicIdentifier;
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => {
                            self.adv(inp, c);
                            self.state = St::BetweenDoctypePublicAndSystemIdentifiers;
                        }
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        b'"' | b'\'' => {
                            if after {
                                self.err(
                                    inp,
                                    sink,
                                    E::MissingWhitespaceBetweenDoctypePublicAndSystemIdentifiers,
                                );
                            }
                            self.start_doctype_id(false, c.b);
                            self.adv(inp, c);
                        }
                        _ => {
                            self.err(inp, sink, E::MissingQuoteBeforeDoctypeSystemIdentifier);
                            self.force_quirks = true;
                            self.state = St::BogusDoctype;
                        }
                    }
                }
                // §13.2.5.67
                St::AfterDoctypeSystemIdentifier => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInDoctype);
                        self.force_quirks = true;
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' => self.adv(inp, c),
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        _ => {
                            self.err(
                                inp,
                                sink,
                                E::UnexpectedCharacterAfterDoctypeSystemIdentifier,
                            );
                            self.state = St::BogusDoctype;
                        }
                    }
                }
                // §13.2.5.68
                St::BogusDoctype => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.emit_doctype(sink);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_doctype(sink);
                        }
                        0 => {
                            self.err(inp, sink, E::UnexpectedNullCharacter);
                            self.adv(inp, c);
                        }
                        _ => self.adv(inp, c),
                    }
                }
                // §13.2.5.69
                St::CdataSection => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInCdata);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b']' => {
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.state = St::CdataSectionBracket;
                        }
                        0 => {
                            let p = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            let r = sink.token(Token::NullCharacter, p);
                            self.apply(r);
                        }
                        _ => self.emit_run(inp, sink, c, &CDATA_STOP),
                    }
                }
                // §13.2.5.70
                St::CdataSectionBracket => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b']' => {
                            self.adv(inp, c);
                            self.state = St::CdataSectionEnd;
                        }
                        _ => {
                            self.state = St::CdataSection;
                            let p = self.token_pos;
                            self.emit_str(sink, "]", p);
                        }
                    }
                }
                // §13.2.5.71
                St::CdataSectionEnd => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b']' => {
                            let p = self.token_pos;
                            self.token_pos = self.pos_at(inp, inp.i);
                            self.adv(inp, c);
                            self.emit_str(sink, "]", p);
                        }
                        Some(c) if c.b == b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                        }
                        _ => {
                            self.state = St::CdataSection;
                            let p = self.token_pos;
                            self.emit_str(sink, "]]", p);
                        }
                    }
                }
                // §13.2.5.72
                St::ProcessingInstructionOpen => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInProcessingInstruction);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    if c.b.is_ascii_alphabetic() || c.b == b'_' {
                        self.state = St::ProcessingInstructionTarget;
                    } else {
                        self.err(
                            inp,
                            sink,
                            E::InvalidFirstCharacterOfProcessingInstructionTarget,
                        );
                        self.temp_to_comment();
                        self.state = St::BogusComment;
                    }
                }
                // §13.2.5.73
                St::ProcessingInstructionTarget => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInProcessingInstruction);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'\t' | b'\n' | 0x0C | b' ' | b'?' | b'>' => {
                            if self.temp.eq_ignore_ascii_case("xml")
                                || self.temp.eq_ignore_ascii_case("xml-stylesheet")
                            {
                                self.err(inp, sink, E::DisallowedProcessingInstructionTarget);
                                self.temp_to_comment();
                                self.state = St::BogusComment;
                            } else {
                                self.pi_data.clear();
                                self.state = St::AfterProcessingInstructionTarget;
                            }
                        }
                        b if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' => {
                            self.temp.push(char::from(b));
                            self.adv(inp, c);
                        }
                        _ => {
                            self.err(inp, sink, E::InvalidProcessingInstructionTarget);
                            self.temp_to_comment();
                            self.state = St::BogusComment;
                        }
                    }
                }
                // §13.2.5.74
                St::AfterProcessingInstructionTarget => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if is_ws(c.b) => self.adv(inp, c),
                        _ => self.state = St::ProcessingInstructionData,
                    }
                }
                // §13.2.5.75
                St::ProcessingInstructionData => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInProcessingInstruction);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    match c.b {
                        b'?' => {
                            self.adv(inp, c);
                            self.state = St::ProcessingInstructionQuestionable;
                        }
                        b'>' => {
                            self.adv(inp, c);
                            self.state = St::Data;
                            self.emit_pi(sink);
                        }
                        _ => copy_run!(self, inp, sink, c, &PI_DATA_STOP, pi_data),
                    }
                }
                // §13.2.5.76
                St::ProcessingInstructionQuestionable => {
                    let Some(c) = next!(self, inp, sink) else {
                        self.err(inp, sink, E::EofInProcessingInstruction);
                        self.emit_eof(inp, sink);
                        return;
                    };
                    if c.b == b'>' {
                        self.adv(inp, c);
                        self.state = St::Data;
                        self.emit_pi(sink);
                    } else {
                        self.pi_data.push('?');
                        self.state = St::ProcessingInstructionData;
                    }
                }
                // §13.2.5.77
                St::CharacterReference => {
                    self.temp.clear();
                    self.temp.push('&');
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b.is_ascii_alphanumeric() => {
                            self.start_named_ref();
                            self.state = St::NamedCharacterReference;
                        }
                        Some(c) if c.b == b'#' => {
                            self.temp.push('#');
                            self.adv(inp, c);
                            self.state = St::NumericCharacterReference;
                        }
                        _ => {
                            self.state = self.return_state;
                            self.flush_temp(sink);
                        }
                    }
                }
                // §13.2.5.78
                St::NamedCharacterReference => {
                    let c = lookahead!(self, inp, sink);
                    match c {
                        Some(c) if c.b.is_ascii_alphanumeric() || c.b == b';' => {
                            let k = self.temp.len().saturating_sub(1);
                            let (lo, hi) = charref::narrow(self.nref_lo, self.nref_hi, k, c.b);
                            if lo >= hi {
                                self.resolve_named_ref(sink, Some(c.b));
                                continue;
                            }
                            self.temp.push(char::from(c.b));
                            debug_assert!(self.temp.len() <= 1 + charref::LONGEST_NAME);
                            self.adv(inp, c);
                            self.nref_lo = lo;
                            self.nref_hi = hi;
                            if charref::is_full_match(lo, hi, k + 1) {
                                self.nref_best = Some((u8::try_from(k + 1).unwrap_or(0), lo));
                                self.nref_best_pos = self.pos_at(inp, inp.i);
                            }
                            if c.b == b';' {
                                self.resolve_named_ref(sink, None);
                            }
                        }
                        Some(c) => self.resolve_named_ref(sink, Some(c.b)),
                        None => self.resolve_named_ref(sink, None),
                    }
                }
                // §13.2.5.79
                St::AmbiguousAmpersand => {
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b.is_ascii_alphanumeric() => {
                            if is_attr_value_state(self.return_state) {
                                self.attr_buf.push(char::from(c.b));
                                self.adv(inp, c);
                            } else {
                                self.emit_cur(inp, sink, c);
                            }
                        }
                        Some(c) if c.b == b';' => {
                            self.err(inp, sink, E::UnknownNamedCharacterReference);
                            self.state = self.return_state;
                        }
                        _ => self.state = self.return_state,
                    }
                }
                // §13.2.5.80
                St::NumericCharacterReference => {
                    self.char_ref_code = 0;
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b'x' || c.b == b'X' => {
                            self.temp.push(char::from(c.b));
                            self.adv(inp, c);
                            self.state = St::HexadecimalCharacterReferenceStart;
                        }
                        _ => self.state = St::DecimalCharacterReferenceStart,
                    }
                }
                // §13.2.5.81, decimal character reference start
                St::HexadecimalCharacterReferenceStart | St::DecimalCharacterReferenceStart => {
                    let hex = self.state == St::HexadecimalCharacterReferenceStart;
                    let c = next!(self, inp, sink);
                    let digit = c.is_some_and(|c| {
                        if hex {
                            c.b.is_ascii_hexdigit()
                        } else {
                            c.b.is_ascii_digit()
                        }
                    });
                    if digit {
                        self.state = if hex {
                            St::HexadecimalCharacterReference
                        } else {
                            St::DecimalCharacterReference
                        };
                    } else {
                        self.err(inp, sink, E::AbsenceOfDigitsInNumericCharacterReference);
                        self.state = self.return_state;
                        self.flush_temp(sink);
                    }
                }
                // §13.2.5.82, §13.2.5.83
                St::HexadecimalCharacterReference | St::DecimalCharacterReference => {
                    let radix = if self.state == St::HexadecimalCharacterReference {
                        16
                    } else {
                        10
                    };
                    let c = next!(self, inp, sink);
                    match c {
                        Some(c) if c.b == b';' => {
                            self.adv(inp, c);
                            self.state = St::NumericCharacterReferenceEnd;
                        }
                        Some(c) if char::from(c.b).is_digit(radix) => {
                            let d = char::from(c.b).to_digit(radix).unwrap_or(0);
                            self.char_ref_code = (self.char_ref_code * radix + d).min(0x11_0000);
                            self.adv(inp, c);
                        }
                        _ => {
                            self.err(inp, sink, E::MissingSemicolonAfterCharacterReference);
                            self.state = St::NumericCharacterReferenceEnd;
                        }
                    }
                }
                // §13.2.5.84
                St::NumericCharacterReferenceEnd => {
                    let (ch, error) = charref::numeric_end(self.char_ref_code);
                    if let Some(e) = error {
                        self.err(inp, sink, e);
                    }
                    self.temp.clear();
                    self.temp.push(ch);
                    self.state = self.return_state;
                    self.flush_temp(sink);
                }
            }
        }
    }

    /// Start a DOCTYPE public or system identifier quoted with `quote`.
    fn start_doctype_id(&mut self, public: bool, quote: u8) {
        let dq = quote == b'"';
        if public {
            self.has_public = true;
            self.doctype_public.clear();
            self.state = if dq {
                State::DoctypePublicIdentifierDoubleQuoted
            } else {
                State::DoctypePublicIdentifierSingleQuoted
            };
        } else {
            self.has_system = true;
            self.doctype_system.clear();
            self.state = if dq {
                State::DoctypeSystemIdentifierDoubleQuoted
            } else {
                State::DoctypeSystemIdentifierSingleQuoted
            };
        }
    }
}
