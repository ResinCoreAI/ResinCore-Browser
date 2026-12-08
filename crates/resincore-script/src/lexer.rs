//! ES2020 tokenizer (ECMA-262 §12, Annex B.1 for scripts).
//!
//! The parser drives the lexer: `/` and `/=` are always lexed as punctuators and re-scanned
//! as a regular expression literal ([`Lexer::rescan_regex`]) where the grammar allows one;
//! `}` is re-scanned as a template continuation ([`Lexer::rescan_template`]) after a
//! substitution. [`tokenize`] is a standalone driver that decides both by a token-based
//! heuristic; it exists for tests and fuzzing.
//!
//! The lexer reports only context-free errors. Things that depend on strictness (legacy octal
//! literals and escapes, `\8`, reserved words) are recorded in token flags and checked by the
//! parser, because a `"use strict"` directive can change strictness after a token was lexed.

use crate::ast::{Interner, Name, StrId, StrPool};
use crate::unicode::{is_id_continue, is_id_start, is_line_terminator, is_whitespace};
use crate::{ErrorKind, ParseLimits, SyntaxError};

/// Token kinds. Keywords are [`Tok::Ident`]; the parser checks the name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tok {
    /// End of input.
    Eof,
    /// Identifier name, including reserved words.
    Ident,
    /// Numeric literal.
    Number,
    /// BigInt literal.
    BigInt,
    /// String literal.
    String,
    /// A template piece: starts at `` ` `` (head) or `}` (continuation).
    Template,
    /// Regular expression literal (only from [`Lexer::rescan_regex`]).
    RegExp,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `.`
    Dot,
    /// `...`
    Ellipsis,
    /// `;`
    Semi,
    /// `,`
    Comma,
    /// `<`
    Lt,
    /// `>`
    Gt,
    /// `<=`
    LtEq,
    /// `>=`
    GtEq,
    /// `==`
    EqEq,
    /// `!=`
    NotEq,
    /// `===`
    EqEqEq,
    /// `!==`
    NotEqEq,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `**`
    StarStar,
    /// `++`
    PlusPlus,
    /// `--`
    MinusMinus,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `>>>`
    UShr,
    /// `&`
    Amp,
    /// `|`
    Pipe,
    /// `^`
    Caret,
    /// `!`
    Bang,
    /// `~`
    Tilde,
    /// `&&`
    AmpAmp,
    /// `||`
    PipePipe,
    /// `?`
    Question,
    /// `??`
    QuestionQuestion,
    /// `?.`
    QuestionDot,
    /// `:`
    Colon,
    /// `=`
    Eq,
    /// `+=`
    PlusEq,
    /// `-=`
    MinusEq,
    /// `*=`
    StarEq,
    /// `/=`
    SlashEq,
    /// `%=`
    PercentEq,
    /// `**=`
    StarStarEq,
    /// `<<=`
    ShlEq,
    /// `>>=`
    ShrEq,
    /// `>>>=`
    UShrEq,
    /// `&=`
    AmpEq,
    /// `|=`
    PipeEq,
    /// `^=`
    CaretEq,
    /// `=>`
    Arrow,
    /// `&&=`
    AmpAmpEq,
    /// `||=`
    PipePipeEq,
    /// `??=`
    QuestionQuestionEq,
    /// `#name` (the name, `#` included, is interned).
    PrivateName,
}

/// The identifier contained a `\u` escape / the string contained an escape.
pub(crate) const F_ESCAPED: u8 = 1;
/// Legacy octal literal, `08`/`09`, legacy octal escape, or `\8`/`\9` (strict-mode errors).
pub(crate) const F_OCTAL: u8 = 2;
/// Template piece ends with `` ` `` (tail).
pub(crate) const F_TAIL: u8 = 4;
/// Template piece has an invalid escape (cooked value undefined).
pub(crate) const F_INVALID_ESCAPE: u8 = 8;

/// One token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Token {
    /// Kind.
    pub kind: Tok,
    /// First byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
    /// A line terminator precedes the token (in whitespace or a comment).
    pub newline_before: bool,
    pub(crate) flags: u8,
    /// Name (identifier, BigInt, regex body, template raw) or string id.
    pub(crate) value: u32,
    /// Template cooked string id, or regex flag bits.
    pub(crate) aux: u32,
    pub(crate) num: f64,
}

impl Token {
    pub(crate) fn name(&self) -> Name {
        Name(self.value)
    }

    pub(crate) fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// The tokenizer.
#[derive(Debug)]
pub struct Lexer<'s> {
    src: &'s str,
    bytes: &'s [u8],
    pos: usize,
    module: bool,
    tokens: u32,
    max_tokens: u32,
    pub(crate) names: Interner,
    pub(crate) strings: StrPool,
    buf16: Vec<u16>,
    buf: String,
    octal_seen: bool,
}

fn hex_val(b: u8) -> Option<u32> {
    (b as char).to_digit(16)
}

fn push_cp(out: &mut Vec<u16>, cp: u32) {
    if cp < 0x10000 {
        out.push(cp as u16);
    } else {
        let c = cp - 0x10000;
        out.push(0xD800 | (c >> 10) as u16);
        out.push(0xDC00 | (c & 0x3FF) as u16);
    }
}

impl<'s> Lexer<'s> {
    /// A lexer over `src`. `module` disables HTML-like comments.
    pub fn new(src: &'s str, limits: &ParseLimits, module: bool) -> Lexer<'s> {
        Lexer {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            module,
            tokens: 0,
            max_tokens: limits.max_tokens,
            names: Interner::default(),
            strings: StrPool::default(),
            buf16: Vec::new(),
            buf: String::new(),
            octal_seen: false,
        }
    }

    pub(crate) fn error(&self, msg: &'static str, at: usize) -> SyntaxError {
        SyntaxError::new(self.src, ErrorKind::Syntax, msg, at as u32)
    }

    fn byte(&self, i: usize) -> Option<u8> {
        self.bytes.get(i).copied()
    }

    fn char_at(&self, i: usize) -> Option<char> {
        self.src.get(i..).and_then(|s| s.chars().next())
    }

    fn starts(&self, i: usize, pat: &[u8]) -> bool {
        self.bytes.get(i..).is_some_and(|s| s.starts_with(pat))
    }

    fn count(&mut self) -> Result<(), SyntaxError> {
        self.tokens += 1;
        if self.tokens > self.max_tokens {
            return Err(SyntaxError::new(
                self.src,
                ErrorKind::TooManyTokens,
                "too many tokens",
                self.pos as u32,
            ));
        }
        Ok(())
    }

    fn token(&self, kind: Tok, start: usize, nl: bool) -> Token {
        Token {
            kind,
            start: start as u32,
            end: self.pos as u32,
            newline_before: nl,
            flags: 0,
            value: 0,
            aux: 0,
            num: 0.0,
        }
    }

    /// Skip whitespace and comments; returns whether a line terminator was seen.
    fn skip_trivia(&mut self) -> Result<bool, SyntaxError> {
        let mut nl = false;
        let at_start = self.pos == 0;
        if at_start && self.starts(0, b"#!") {
            self.skip_line_comment();
        }
        loop {
            let Some(b) = self.byte(self.pos) else {
                return Ok(nl);
            };
            match b {
                b' ' | b'\t' | 0x0B | 0x0C => self.pos += 1,
                b'\n' | b'\r' => {
                    nl = true;
                    self.pos += 1;
                }
                b'/' if self.byte(self.pos + 1) == Some(b'/') => self.skip_line_comment(),
                b'/' if self.byte(self.pos + 1) == Some(b'*') => {
                    let start = self.pos;
                    self.pos += 2;
                    loop {
                        match self.byte(self.pos) {
                            None => return Err(self.error("unterminated comment", start)),
                            Some(b'*') if self.byte(self.pos + 1) == Some(b'/') => {
                                self.pos += 2;
                                break;
                            }
                            Some(b'\n' | b'\r') => {
                                nl = true;
                                self.pos += 1;
                            }
                            Some(b) if b < 0x80 => self.pos += 1,
                            Some(_) => {
                                let c = self.char_at(self.pos).unwrap_or(' ');
                                if c == '\u{2028}' || c == '\u{2029}' {
                                    nl = true;
                                }
                                self.pos += c.len_utf8();
                            }
                        }
                    }
                }
                b'<' if !self.module && self.starts(self.pos, b"<!--") => self.skip_line_comment(),
                b'-' if !self.module && (nl || at_start) && self.starts(self.pos, b"-->") => {
                    self.skip_line_comment()
                }
                b if b < 0x80 => return Ok(nl),
                _ => {
                    let c = self.char_at(self.pos).unwrap_or('\0');
                    if c == '\u{2028}' || c == '\u{2029}' {
                        nl = true;
                    } else if !is_whitespace(c) {
                        return Ok(nl);
                    }
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(c) = self.char_at(self.pos) {
            if is_line_terminator(c) {
                break;
            }
            self.pos += c.len_utf8();
        }
    }

    /// The next token. `/` is a punctuator and `}` is [`Tok::RBrace`].
    pub fn next_token(&mut self) -> Result<Token, SyntaxError> {
        let nl = self.skip_trivia()?;
        let start = self.pos;
        self.count()?;
        let Some(b) = self.byte(start) else {
            return Ok(self.token(Tok::Eof, start, nl));
        };
        let p = |s: &mut Self, kind: Tok, len: usize| {
            s.pos += len;
            Ok(s.token(kind, start, nl))
        };
        let next = self.byte(start + 1);
        let next2 = self.byte(start + 2);
        match b {
            b'(' => p(self, Tok::LParen, 1),
            b')' => p(self, Tok::RParen, 1),
            b'{' => p(self, Tok::LBrace, 1),
            b'}' => p(self, Tok::RBrace, 1),
            b'[' => p(self, Tok::LBracket, 1),
            b']' => p(self, Tok::RBracket, 1),
            b';' => p(self, Tok::Semi, 1),
            b',' => p(self, Tok::Comma, 1),
            b':' => p(self, Tok::Colon, 1),
            b'~' => p(self, Tok::Tilde, 1),
            b'.' => match next {
                Some(b'0'..=b'9') => self.scan_number(start, nl),
                Some(b'.') if next2 == Some(b'.') => p(self, Tok::Ellipsis, 3),
                _ => p(self, Tok::Dot, 1),
            },
            b'?' => match next {
                Some(b'?') if next2 == Some(b'=') => p(self, Tok::QuestionQuestionEq, 3),
                Some(b'?') => p(self, Tok::QuestionQuestion, 2),
                Some(b'.') if !matches!(next2, Some(b'0'..=b'9')) => p(self, Tok::QuestionDot, 2),
                _ => p(self, Tok::Question, 1),
            },
            b'<' => match (next, next2) {
                (Some(b'<'), Some(b'=')) => p(self, Tok::ShlEq, 3),
                (Some(b'<'), _) => p(self, Tok::Shl, 2),
                (Some(b'='), _) => p(self, Tok::LtEq, 2),
                _ => p(self, Tok::Lt, 1),
            },
            b'>' => {
                if self.starts(start, b">>>=") {
                    p(self, Tok::UShrEq, 4)
                } else if self.starts(start, b">>>") {
                    p(self, Tok::UShr, 3)
                } else if self.starts(start, b">>=") {
                    p(self, Tok::ShrEq, 3)
                } else if next == Some(b'>') {
                    p(self, Tok::Shr, 2)
                } else if next == Some(b'=') {
                    p(self, Tok::GtEq, 2)
                } else {
                    p(self, Tok::Gt, 1)
                }
            }
            b'=' => match (next, next2) {
                (Some(b'='), Some(b'=')) => p(self, Tok::EqEqEq, 3),
                (Some(b'='), _) => p(self, Tok::EqEq, 2),
                (Some(b'>'), _) => p(self, Tok::Arrow, 2),
                _ => p(self, Tok::Eq, 1),
            },
            b'!' => match (next, next2) {
                (Some(b'='), Some(b'=')) => p(self, Tok::NotEqEq, 3),
                (Some(b'='), _) => p(self, Tok::NotEq, 2),
                _ => p(self, Tok::Bang, 1),
            },
            b'+' => match next {
                Some(b'+') => p(self, Tok::PlusPlus, 2),
                Some(b'=') => p(self, Tok::PlusEq, 2),
                _ => p(self, Tok::Plus, 1),
            },
            b'-' => match next {
                Some(b'-') => p(self, Tok::MinusMinus, 2),
                Some(b'=') => p(self, Tok::MinusEq, 2),
                _ => p(self, Tok::Minus, 1),
            },
            b'*' => match (next, next2) {
                (Some(b'*'), Some(b'=')) => p(self, Tok::StarStarEq, 3),
                (Some(b'*'), _) => p(self, Tok::StarStar, 2),
                (Some(b'='), _) => p(self, Tok::StarEq, 2),
                _ => p(self, Tok::Star, 1),
            },
            b'/' => match next {
                Some(b'=') => p(self, Tok::SlashEq, 2),
                _ => p(self, Tok::Slash, 1),
            },
            b'%' => match next {
                Some(b'=') => p(self, Tok::PercentEq, 2),
                _ => p(self, Tok::Percent, 1),
            },
            b'&' => match next {
                Some(b'&') if next2 == Some(b'=') => p(self, Tok::AmpAmpEq, 3),
                Some(b'&') => p(self, Tok::AmpAmp, 2),
                Some(b'=') => p(self, Tok::AmpEq, 2),
                _ => p(self, Tok::Amp, 1),
            },
            b'|' => match next {
                Some(b'|') if next2 == Some(b'=') => p(self, Tok::PipePipeEq, 3),
                Some(b'|') => p(self, Tok::PipePipe, 2),
                Some(b'=') => p(self, Tok::PipeEq, 2),
                _ => p(self, Tok::Pipe, 1),
            },
            b'^' => match next {
                Some(b'=') => p(self, Tok::CaretEq, 2),
                _ => p(self, Tok::Caret, 1),
            },
            b'0'..=b'9' => self.scan_number(start, nl),
            b'#' => {
                let mut t = self.scan_ident(start + 1, nl)?;
                let text = format!("#{}", self.names.get(t.name()));
                t.value = self.names.intern(&text).0;
                t.kind = Tok::PrivateName;
                t.start = start as u32;
                Ok(t)
            }
            b'"' | b'\'' => self.scan_string(start, nl),
            b'`' => self.scan_template(start, nl),
            _ => self.scan_ident(start, nl),
        }
    }

    /// Re-scan a `/` or `/=` token as a regular expression literal.
    pub fn rescan_regex(&mut self, slash: &Token) -> Result<Token, SyntaxError> {
        let start = slash.start as usize;
        self.pos = start + 1;
        let mut in_class = false;
        loop {
            let Some(c) = self.char_at(self.pos) else {
                return Err(self.error("unterminated regular expression", start));
            };
            if is_line_terminator(c) {
                return Err(self.error("unterminated regular expression", start));
            }
            self.pos += c.len_utf8();
            match c {
                '\\' => match self.char_at(self.pos) {
                    Some(d) if !is_line_terminator(d) => self.pos += d.len_utf8(),
                    _ => return Err(self.error("unterminated regular expression", start)),
                },
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => break,
                _ => {}
            }
        }
        let body_end = self.pos - 1;
        let mut flags = 0u32;
        while let Some(c) = self.char_at(self.pos) {
            if c == '\\' {
                return Err(self.error("escape sequence in regular expression flags", self.pos));
            }
            if !is_id_continue(c) {
                break;
            }
            let bit = match c {
                'g' => 1,
                'i' => 2,
                'm' => 4,
                's' => 8,
                'u' => 16,
                'y' => 32,
                'd' => 64,
                _ => return Err(self.error("invalid regular expression flag", self.pos)),
            };
            if flags & bit != 0 {
                return Err(self.error("duplicate regular expression flag", self.pos));
            }
            flags |= bit;
            self.pos += c.len_utf8();
        }
        let body = self.src.get(start + 1..body_end).unwrap_or("");
        let mut t = self.token(Tok::RegExp, start, slash.newline_before);
        t.value = self.names.intern(body).0;
        t.aux = flags;
        Ok(t)
    }

    /// Re-scan a `}` token as the continuation of a template literal.
    pub fn rescan_template(&mut self, rbrace: &Token) -> Result<Token, SyntaxError> {
        self.scan_template(rbrace.start as usize, rbrace.newline_before)
    }

    fn scan_template(&mut self, start: usize, nl: bool) -> Result<Token, SyntaxError> {
        self.pos = start + 1;
        let content_start = self.pos;
        let mut cooked = std::mem::take(&mut self.buf16);
        cooked.clear();
        let mut invalid = false;
        let tail;
        let content_end;
        loop {
            let Some(c) = self.char_at(self.pos) else {
                self.buf16 = cooked;
                return Err(self.error("unterminated template literal", start));
            };
            match c {
                '`' => {
                    content_end = self.pos;
                    self.pos += 1;
                    tail = true;
                    break;
                }
                '$' if self.byte(self.pos + 1) == Some(b'{') => {
                    content_end = self.pos;
                    self.pos += 2;
                    tail = false;
                    break;
                }
                '\\' => {
                    self.pos += 1;
                    if !self.escape(&mut cooked, true)? {
                        invalid = true;
                    }
                }
                '\r' => {
                    self.pos += 1;
                    if self.byte(self.pos) == Some(b'\n') {
                        self.pos += 1;
                    }
                    cooked.push(b'\n' as u16);
                }
                _ => {
                    self.pos += c.len_utf8();
                    let mut units = [0u16; 2];
                    cooked.extend_from_slice(c.encode_utf16(&mut units));
                }
            }
        }
        let raw_src = self.src.get(content_start..content_end).unwrap_or("");
        let raw = if raw_src.contains('\r') {
            let mut s = std::mem::take(&mut self.buf);
            s.clear();
            s.push_str(&raw_src.replace("\r\n", "\n").replace('\r', "\n"));
            let n = self.names.intern(&s);
            self.buf = s;
            n
        } else {
            self.names.intern(raw_src)
        };
        let mut t = self.token(Tok::Template, start, nl);
        t.value = raw.0;
        if invalid {
            t.flags |= F_INVALID_ESCAPE;
        } else {
            t.aux = self.strings.push(&cooked).0;
        }
        if tail {
            t.flags |= F_TAIL;
        }
        self.buf16 = cooked;
        Ok(t)
    }

    /// Scan an escape after `\` (already consumed). Returns `Ok(false)` for an escape that is
    /// invalid in a template (only when `template`); strings report errors instead.
    fn escape(&mut self, out: &mut Vec<u16>, template: bool) -> Result<bool, SyntaxError> {
        let at = self.pos - 1;
        let Some(c) = self.char_at(self.pos) else {
            return Err(self.error("unterminated escape sequence", at));
        };
        self.pos += c.len_utf8();
        let simple = match c {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'b' => Some('\u{8}'),
            'f' => Some('\u{C}'),
            'v' => Some('\u{B}'),
            _ => None,
        };
        if let Some(s) = simple {
            out.push(s as u16);
            return Ok(true);
        }
        match c {
            '\r' => {
                if self.byte(self.pos) == Some(b'\n') {
                    self.pos += 1;
                }
                Ok(true)
            }
            '\n' | '\u{2028}' | '\u{2029}' => Ok(true),
            '0' if !matches!(self.byte(self.pos), Some(b'0'..=b'9')) => {
                out.push(0);
                Ok(true)
            }
            '0'..='9' if template => Ok(false),
            '8' | '9' => {
                self.mark_octal();
                out.push(c as u16);
                Ok(true)
            }
            '0'..='7' => {
                self.mark_octal();
                let mut v = c as u32 - '0' as u32;
                let max_digits = if v <= 3 { 2 } else { 1 };
                for _ in 0..max_digits {
                    match self.byte(self.pos) {
                        Some(d @ b'0'..=b'7') => {
                            v = v * 8 + (d - b'0') as u32;
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                out.push(v as u16);
                Ok(true)
            }
            'x' => {
                match (
                    self.byte(self.pos).and_then(hex_val),
                    self.byte(self.pos + 1).and_then(hex_val),
                ) {
                    (Some(a), Some(b)) => {
                        self.pos += 2;
                        out.push((a * 16 + b) as u16);
                        Ok(true)
                    }
                    _ if template => Ok(false),
                    _ => Err(self.error("invalid hexadecimal escape sequence", at)),
                }
            }
            'u' => match self.unicode_escape_body() {
                Some(cp) => {
                    push_cp(out, cp);
                    Ok(true)
                }
                None if template => Ok(false),
                None => Err(self.error("invalid Unicode escape sequence", at)),
            },
            _ => {
                let mut units = [0u16; 2];
                out.extend_from_slice(c.encode_utf16(&mut units));
                Ok(true)
            }
        }
    }

    /// `pending_octal` marker for the token being scanned (strings only).
    fn mark_octal(&mut self) {
        self.octal_seen = true;
    }

    /// After `\u`: `XXXX` or `{X...}`; returns the code point.
    fn unicode_escape_body(&mut self) -> Option<u32> {
        if self.byte(self.pos) == Some(b'{') {
            let mut i = self.pos + 1;
            let mut v: u32 = 0;
            let mut digits = 0;
            while let Some(d) = self.byte(i).and_then(hex_val) {
                v = v.saturating_mul(16).saturating_add(d);
                if v > 0x10FFFF {
                    return None;
                }
                digits += 1;
                i += 1;
            }
            if digits == 0 || self.byte(i) != Some(b'}') {
                return None;
            }
            self.pos = i + 1;
            Some(v)
        } else {
            let mut v = 0;
            for k in 0..4 {
                v = v * 16 + self.byte(self.pos + k).and_then(hex_val)?;
            }
            self.pos += 4;
            Some(v)
        }
    }

    fn scan_string(&mut self, start: usize, nl: bool) -> Result<Token, SyntaxError> {
        let quote = self.bytes[start];
        self.pos = start + 1;
        let mut out = std::mem::take(&mut self.buf16);
        out.clear();
        let mut escaped = false;
        self.octal_seen = false;
        loop {
            let Some(c) = self.char_at(self.pos) else {
                self.buf16 = out;
                return Err(self.error("unterminated string literal", start));
            };
            if c as u32 == quote as u32 {
                self.pos += 1;
                break;
            }
            match c {
                '\\' => {
                    escaped = true;
                    self.pos += 1;
                    if let Err(e) = self.escape(&mut out, false) {
                        self.buf16 = out;
                        return Err(e);
                    }
                }
                '\n' | '\r' => {
                    self.buf16 = out;
                    return Err(self.error("unterminated string literal", start));
                }
                _ => {
                    self.pos += c.len_utf8();
                    let mut units = [0u16; 2];
                    out.extend_from_slice(c.encode_utf16(&mut units));
                }
            }
        }
        let mut t = self.token(Tok::String, start, nl);
        t.value = self.strings.push(&out).0;
        if escaped {
            t.flags |= F_ESCAPED;
        }
        if self.octal_seen {
            t.flags |= F_OCTAL;
        }
        self.buf16 = out;
        Ok(t)
    }

    fn scan_number(&mut self, start: usize, nl: bool) -> Result<Token, SyntaxError> {
        self.pos = start;
        let b0 = self.bytes[start];
        let b1 = self.byte(start + 1);
        let mut kind = Tok::Number;
        let mut flags = 0;
        let mut value: f64;
        let mut bigint_digits: Option<(usize, usize)> = None;
        let radix = match (b0, b1) {
            (b'0', Some(b'x' | b'X')) => 16,
            (b'0', Some(b'o' | b'O')) => 8,
            (b'0', Some(b'b' | b'B')) => 2,
            _ => 10,
        };
        if radix != 10 {
            self.pos += 2;
            let digits_start = self.pos;
            let mut int: u64 = 0;
            let mut big = false;
            value = 0.0;
            self.scan_digits(radix, start)?;
            let digits_end = self.pos;
            self.pos = digits_start;
            while self.pos < digits_end {
                let Some(d) = self
                    .byte(self.pos)
                    .and_then(|b| (b as char).to_digit(radix))
                else {
                    // A numeric separator.
                    self.pos += 1;
                    continue;
                };
                if !big {
                    match int
                        .checked_mul(radix as u64)
                        .and_then(|v| v.checked_add(d as u64))
                    {
                        Some(v) => int = v,
                        None => {
                            big = true;
                            value = int as f64;
                        }
                    }
                }
                if big {
                    value = value * radix as f64 + d as f64;
                }
                self.pos += 1;
            }
            if self.pos == digits_start {
                return Err(self.error("missing digits after numeric prefix", start));
            }
            if !big {
                value = int as f64;
            }
            if self.byte(self.pos) == Some(b'n') {
                bigint_digits = Some((start, self.pos));
                self.pos += 1;
                kind = Tok::BigInt;
            }
        } else if b0 == b'0' && matches!(b1, Some(b'0'..=b'9')) {
            // Legacy octal (`017`) or non-octal decimal (`019`, `08.5`).
            flags |= F_OCTAL;
            self.pos += 1;
            let digits_start = self.pos;
            let mut octal = true;
            // Numeric separators are not allowed in legacy octal-like literals.
            while let Some(d @ b'0'..=b'9') = self.byte(self.pos) {
                if d >= b'8' {
                    octal = false;
                }
                self.pos += 1;
            }
            if octal {
                value = 0.0;
                for &d in self.bytes.get(digits_start..self.pos).unwrap_or(&[]) {
                    value = value * 8.0 + (d - b'0') as f64;
                }
            } else {
                self.scan_fraction_exponent(start)?;
                value = self
                    .src
                    .get(start..self.pos)
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(f64::NAN);
            }
            if matches!(self.byte(self.pos), Some(b'n' | b'_')) {
                return Err(self.error("invalid numeric literal", start));
            }
        } else {
            if b0 == b'0' && b1 == Some(b'_') {
                return Err(self.error("numeric separator after leading zero", start));
            }
            self.scan_digits(10, start)?;
            let int_end = self.pos;
            let is_int = self.scan_fraction_exponent(start)? && int_end > start;
            if is_int && self.byte(self.pos) == Some(b'n') {
                bigint_digits = Some((start, self.pos));
                self.pos += 1;
                kind = Tok::BigInt;
                value = 0.0;
            } else {
                value = self
                    .src
                    .get(start..self.pos)
                    .map(|s| s.replace('_', ""))
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(f64::NAN);
            }
        }
        // The source character after a numeric literal must not be IdentifierStart or a digit.
        if self
            .char_at(self.pos)
            .is_some_and(|c| c.is_ascii_digit() || c == '\\' || is_id_start(c))
        {
            return Err(self.error("identifier starts immediately after numeric literal", start));
        }
        let mut t = self.token(kind, start, nl);
        t.flags = flags;
        t.num = value;
        if let Some((a, b)) = bigint_digits {
            let digits = self.src.get(a..b).unwrap_or("0").replace('_', "");
            t.value = self.names.intern(&digits).0;
        }
        Ok(t)
    }

    /// Scan `.digits` and an exponent after the integer part; returns `true` when neither was
    /// present (the literal is an integer).
    fn scan_fraction_exponent(&mut self, start: usize) -> Result<bool, SyntaxError> {
        let mut is_int = true;
        if self.byte(self.pos) == Some(b'.') {
            is_int = false;
            self.pos += 1;
            if self.byte(self.pos) == Some(b'_') {
                return Err(self.error("numeric separator must be between digits", start));
            }
            self.scan_digits(10, start)?;
        }
        if matches!(self.byte(self.pos), Some(b'e' | b'E')) {
            is_int = false;
            self.pos += 1;
            if matches!(self.byte(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let digits = self.pos;
            if self.byte(self.pos) == Some(b'_') {
                return Err(self.error("numeric separator must be between digits", start));
            }
            self.scan_digits(10, start)?;
            if self.pos == digits {
                return Err(self.error("missing exponent digits", start));
            }
        }
        Ok(is_int)
    }

    /// Digits of `radix` with numeric separators (`1_000`): a `_` must sit between digits.
    fn scan_digits(&mut self, radix: u32, start: usize) -> Result<(), SyntaxError> {
        let begin = self.pos;
        let mut prev_digit = false;
        loop {
            match self.byte(self.pos) {
                Some(b'_') => {
                    if !prev_digit {
                        return Err(self.error("numeric separator must be between digits", start));
                    }
                    prev_digit = false;
                }
                Some(b) if (b as char).is_digit(radix) => prev_digit = true,
                _ => break,
            }
            self.pos += 1;
        }
        if self.pos > begin && !prev_digit {
            return Err(self.error("numeric separator must be between digits", start));
        }
        Ok(())
    }

    fn scan_ident(&mut self, start: usize, nl: bool) -> Result<Token, SyntaxError> {
        self.pos = start;
        let mut escaped = false;
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        let mut first = true;
        while let Some(c) = self.char_at(self.pos) {
            if c == '\\' {
                if !escaped {
                    buf.push_str(self.src.get(start..self.pos).unwrap_or(""));
                    escaped = true;
                }
                let at = self.pos;
                self.pos += 1;
                if self.byte(self.pos) != Some(b'u') {
                    self.buf = buf;
                    return Err(self.error("invalid escape in identifier", at));
                }
                self.pos += 1;
                let cp = self.unicode_escape_body();
                let ch = cp.and_then(char::from_u32);
                let ok = ch.is_some_and(|ch| {
                    if first {
                        is_id_start(ch)
                    } else {
                        is_id_continue(ch)
                    }
                });
                match (ok, ch) {
                    (true, Some(ch)) => buf.push(ch),
                    _ => {
                        self.buf = buf;
                        return Err(self.error("invalid identifier escape", at));
                    }
                }
            } else {
                let ok = if first {
                    is_id_start(c)
                } else {
                    is_id_continue(c)
                };
                if !ok {
                    break;
                }
                if escaped {
                    buf.push(c);
                }
                self.pos += c.len_utf8();
            }
            first = false;
        }
        if self.pos == start {
            self.buf = buf;
            return Err(self.error("unexpected character", start));
        }
        let name = if escaped {
            self.names.intern(&buf)
        } else {
            self.names
                .intern(self.src.get(start..self.pos).unwrap_or(""))
        };
        self.buf = buf;
        let mut t = self.token(Tok::Ident, start, nl);
        t.value = name.0;
        if escaped {
            t.flags |= F_ESCAPED;
        }
        Ok(t)
    }

    /// Text of an interned name produced by this lexer.
    pub fn name_text(&self, token: &Token) -> &str {
        match token.kind {
            Tok::Ident | Tok::BigInt | Tok::RegExp | Tok::Template | Tok::PrivateName => {
                self.names.get(token.name())
            }
            _ => "",
        }
    }

    /// UTF-16 value of a string literal token.
    pub fn string_value(&self, token: &Token) -> &[u16] {
        match token.kind {
            Tok::String => self.strings.get(StrId(token.value)),
            Tok::Template if !token.has(F_INVALID_ESCAPE) => self.strings.get(StrId(token.aux)),
            _ => &[],
        }
    }

    /// Current byte position (a token boundary).
    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    /// Position the lexer at byte `pos` (a token boundary previously returned by [`Self::pos`]).
    pub(crate) fn reset(&mut self, pos: usize) {
        self.pos = pos;
    }
}

/// Tokenize a whole source with a heuristic for `/` (regex after an operator, keyword or
/// opening bracket) and for `}` (template continuation when it closes a substitution).
///
/// The parser does not use this; it exists for tests and the `js_lexer` fuzz target.
pub fn tokenize(src: &str, limits: &ParseLimits, module: bool) -> Result<Vec<Token>, SyntaxError> {
    if src.len() > limits.max_source_len {
        return Err(SyntaxError::new(
            src,
            ErrorKind::SourceTooLong,
            "source too long",
            0,
        ));
    }
    let mut lx = Lexer::new(src, limits, module);
    let mut out = Vec::new();
    // true = this `{` opened a template substitution.
    let mut braces: Vec<bool> = Vec::new();
    let max_braces = limits.max_nesting as usize;
    loop {
        let mut t = lx.next_token()?;
        let regex_ok = match out.last() {
            None => true,
            Some(prev) => regex_allowed_after(&lx, prev),
        };
        match t.kind {
            Tok::Slash | Tok::SlashEq if regex_ok => t = lx.rescan_regex(&t)?,
            Tok::RBrace if braces.pop() == Some(true) => t = lx.rescan_template(&t)?,
            Tok::LBrace => {
                if braces.len() >= max_braces {
                    return Err(SyntaxError::new(
                        src,
                        ErrorKind::NestingTooDeep,
                        "nesting too deep",
                        t.start,
                    ));
                }
                braces.push(false);
            }
            _ => {}
        }
        if t.kind == Tok::Template && !t.has(F_TAIL) {
            if braces.len() >= max_braces {
                return Err(SyntaxError::new(
                    src,
                    ErrorKind::NestingTooDeep,
                    "nesting too deep",
                    t.start,
                ));
            }
            braces.push(true);
        }
        let eof = t.kind == Tok::Eof;
        out.push(t);
        if eof {
            return Ok(out);
        }
    }
}

fn regex_allowed_after(lx: &Lexer<'_>, prev: &Token) -> bool {
    match prev.kind {
        Tok::Number
        | Tok::BigInt
        | Tok::String
        | Tok::RegExp
        | Tok::RParen
        | Tok::RBracket
        | Tok::RBrace => false,
        Tok::Template => !prev.has(F_TAIL),
        Tok::Ident => matches!(
            lx.name_text(prev),
            "return"
                | "typeof"
                | "instanceof"
                | "in"
                | "of"
                | "new"
                | "delete"
                | "void"
                | "throw"
                | "case"
                | "do"
                | "else"
                | "yield"
                | "await"
        ),
        _ => true,
    }
}
