//! CSS Syntax Level 3 tokenizer (§4 "Tokenization").
//!
//! - Input preprocessing (CR, FF, CRLF → LF; U+0000 → U+FFFD) is done once up front by
//!   [`preprocess`]; the tokenizer itself works on the preprocessed text.
//! - Every loop advances by at least one code point, so tokenizing is linear in the input.
//! - `unicode-range` tokens are only produced when asked for ([`Tokenizer::with_unicode_range`]):
//!   the 2021 Syntax draft that css-parsing-tests follows has them, current browsers do not
//!   (they break selectors such as `u+a`).

use std::borrow::Cow;

/// A numeric value of a `<number>`, `<percentage>` or `<dimension>` token.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Num {
    /// The value (clamped to the finite `f64` range).
    pub value: f64,
    /// `true` for the "integer" type flag (no `.` and no exponent in the source).
    pub is_integer: bool,
    /// `true` when the source starts with `+` or `-`.
    pub signed: bool,
    /// Byte range of the number's representation in the preprocessed source.
    pub repr: (u32, u32),
}

impl Num {
    /// The value as an `i32`, saturating; `None` unless the type flag is "integer".
    pub fn int_value(&self) -> Option<i32> {
        if !self.is_integer {
            return None;
        }
        let v = self.value;
        Some(if v >= i32::MAX as f64 {
            i32::MAX
        } else if v <= i32::MIN as f64 {
            i32::MIN
        } else {
            v as i32
        })
    }
}

/// A CSS token. Opening tokens (`function`, `(`, `[`, `{`) and their closing tokens become
/// blocks in [`crate::syntax::Item`].
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// `<ident-token>`.
    Ident(Box<str>),
    /// `<function-token>` (the name, without the `(`).
    Function(Box<str>),
    /// `<at-keyword-token>` (without the `@`).
    AtKeyword(Box<str>),
    /// `<hash-token>`; `true` when the type flag is "id".
    Hash(Box<str>, bool),
    /// `<string-token>`.
    String(Box<str>),
    /// `<bad-string-token>`.
    BadString,
    /// `<url-token>`.
    Url(Box<str>),
    /// `<bad-url-token>`.
    BadUrl,
    /// `<delim-token>`.
    Delim(char),
    /// `<number-token>`.
    Number(Num),
    /// `<percentage-token>`.
    Percentage(Num),
    /// `<dimension-token>`: value and unit.
    Dimension(Num, Box<str>),
    /// `<unicode-range-token>` (only with [`Tokenizer::with_unicode_range`]).
    UnicodeRange(u32, u32),
    /// `~=`.
    IncludeMatch,
    /// `|=`.
    DashMatch,
    /// `^=`.
    PrefixMatch,
    /// `$=`.
    SuffixMatch,
    /// `*=`.
    SubstringMatch,
    /// `||`.
    Column,
    /// `<whitespace-token>`.
    Whitespace,
    /// `<!--`.
    Cdo,
    /// `-->`.
    Cdc,
    /// `:`.
    Colon,
    /// `;`.
    Semicolon,
    /// `,`.
    Comma,
    /// `[`.
    LBracket,
    /// `]`.
    RBracket,
    /// `(`.
    LParen,
    /// `)`.
    RParen,
    /// `{`.
    LBrace,
    /// `}`.
    RBrace,
}

/// A tokenizer parse error (the token stream is still produced; see the Syntax spec).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenError {
    /// A string reached the end of the input.
    EofInString,
    /// A `url(` reached the end of the input.
    EofInUrl,
    /// A comment reached the end of the input.
    EofInComment,
    /// A newline inside a string (a `<bad-string-token>`).
    BadString,
    /// A `<bad-url-token>`.
    BadUrl,
    /// `\` not followed by a valid escape.
    BadEscape,
}

/// Apply the Syntax §3.3 preprocessing: CR, FF and CRLF become LF; U+0000 becomes U+FFFD.
/// Borrows when nothing changes.
pub fn preprocess(css: &str) -> Cow<'_, str> {
    if !css.bytes().any(|b| b == b'\r' || b == 0x0C || b == 0) {
        return Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len() + 8);
    let mut chars = css.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\x0C' => out.push('\n'),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Tokenizer over preprocessed text (see [`preprocess`]).
pub struct Tokenizer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    unicode_range: bool,
    errors: Vec<(TokenError, u32)>,
    max_errors: usize,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-'
}

fn is_ws(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\n'
}

fn is_non_printable(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0B' | '\x0E'..='\x1F' | '\x7F')
}

fn hex_val(c: char) -> Option<u32> {
    c.to_digit(16)
}

fn valid_escape(a: Option<char>, b: Option<char>) -> bool {
    // `\` followed by EOF is a valid escape (it yields U+FFFD); `\` + newline is not.
    a == Some('\\') && b != Some('\n')
}

fn starts_ident(a: Option<char>, b: Option<char>, c: Option<char>) -> bool {
    match a {
        Some('-') => b.is_some_and(|b| is_name_start(b) || b == '-') || valid_escape(b, c),
        Some('\\') => valid_escape(a, b),
        Some(a) => is_name_start(a),
        None => false,
    }
}

fn starts_number(a: Option<char>, b: Option<char>, c: Option<char>) -> bool {
    match a {
        Some('+') | Some('-') => {
            b.is_some_and(|b| b.is_ascii_digit())
                || (b == Some('.') && c.is_some_and(|c| c.is_ascii_digit()))
        }
        Some('.') => b.is_some_and(|b| b.is_ascii_digit()),
        Some(a) => a.is_ascii_digit(),
        None => false,
    }
}

impl<'a> Tokenizer<'a> {
    /// A tokenizer over `src`, which must already be preprocessed.
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            unicode_range: false,
            errors: Vec::new(),
            max_errors: 1000,
        }
    }

    /// Also produce `<unicode-range-token>`s (2021 Syntax draft behaviour).
    pub fn with_unicode_range(mut self, on: bool) -> Self {
        self.unicode_range = on;
        self
    }

    /// Keep at most `max` errors (all later ones are dropped).
    pub fn with_max_errors(mut self, max: usize) -> Self {
        self.max_errors = max;
        self
    }

    /// Errors so far, with byte offsets.
    pub fn errors(&self) -> &[(TokenError, u32)] {
        &self.errors
    }

    /// Take the collected errors.
    pub fn take_errors(&mut self) -> Vec<(TokenError, u32)> {
        std::mem::take(&mut self.errors)
    }

    /// Current byte offset.
    pub fn position(&self) -> usize {
        self.pos
    }

    fn error(&mut self, e: TokenError) {
        if self.errors.len() < self.max_errors {
            self.errors.push((e, self.pos as u32));
        }
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        // Fast path for ASCII.
        let mut i = self.pos;
        let mut k = 0;
        loop {
            let b = *self.bytes.get(i)?;
            let (c, len) = if b < 0x80 {
                (b as char, 1)
            } else {
                let c = self.src.get(i..)?.chars().next()?;
                (c, c.len_utf8())
            };
            if k == n {
                return Some(c);
            }
            k += 1;
            i += len;
        }
    }

    fn peek(&self) -> Option<char> {
        self.peek_at(0)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn consume_comments(&mut self) {
        while self.bytes.get(self.pos) == Some(&b'/') && self.bytes.get(self.pos + 1) == Some(&b'*')
        {
            let start = self.pos + 2;
            match self.src.get(start..).and_then(|s| s.find("*/")) {
                Some(i) => self.pos = start + i + 2,
                None => {
                    self.pos = self.bytes.len();
                    self.error(TokenError::EofInComment);
                }
            }
        }
    }

    /// Consume an escaped code point (the `\` is already consumed).
    fn consume_escape(&mut self) -> char {
        let Some(c) = self.bump() else {
            self.error(TokenError::BadEscape);
            return '\u{FFFD}';
        };
        if let Some(h) = hex_val(c) {
            let mut v = h;
            let mut n = 1;
            while n < 6 {
                match self.peek().and_then(hex_val) {
                    Some(h) => {
                        v = v * 16 + h;
                        self.pos += 1;
                        n += 1;
                    }
                    None => break,
                }
            }
            if self.peek().is_some_and(is_ws) {
                self.pos += 1;
            }
            if v == 0 || (0xD800..=0xDFFF).contains(&v) || v > 0x10FFFF {
                '\u{FFFD}'
            } else {
                char::from_u32(v).unwrap_or('\u{FFFD}')
            }
        } else {
            c
        }
    }

    fn consume_name(&mut self) -> String {
        let mut s = String::new();
        loop {
            match self.peek() {
                Some(c) if is_name(c) => {
                    s.push(c);
                    self.pos += c.len_utf8();
                }
                Some('\\') if valid_escape(Some('\\'), self.peek_at(1)) => {
                    self.pos += 1;
                    let c = self.consume_escape();
                    s.push(c);
                }
                _ => return s,
            }
        }
    }

    fn consume_number(&mut self) -> Num {
        let start = self.pos;
        let mut is_integer = true;
        let signed = matches!(self.peek(), Some('+') | Some('-'));
        if signed {
            self.pos += 1;
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some('.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 2;
            is_integer = false;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            let b = self.peek_at(1);
            let c = self.peek_at(2);
            let ok = b.is_some_and(|b| b.is_ascii_digit())
                || (matches!(b, Some('+') | Some('-')) && c.is_some_and(|c| c.is_ascii_digit()));
            if ok {
                self.pos += if b.is_some_and(|b| b.is_ascii_digit()) {
                    1
                } else {
                    2
                };
                is_integer = false;
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
        }
        let repr = self.src.get(start..self.pos).unwrap_or("0");
        let mut value: f64 = repr.parse().unwrap_or(0.0);
        if !value.is_finite() {
            value = if value > 0.0 { f64::MAX } else { f64::MIN };
        }
        Num {
            value,
            is_integer,
            signed,
            repr: (start as u32, self.pos as u32),
        }
    }

    fn consume_numeric(&mut self) -> Token {
        let n = self.consume_number();
        if starts_ident(self.peek(), self.peek_at(1), self.peek_at(2)) {
            let unit = self.consume_name();
            Token::Dimension(n, unit.into_boxed_str())
        } else if self.peek() == Some('%') {
            self.pos += 1;
            Token::Percentage(n)
        } else {
            Token::Number(n)
        }
    }

    fn consume_bad_url_remnants(&mut self) {
        loop {
            match self.bump() {
                None | Some(')') => return,
                Some('\\') if self.peek() != Some('\n') => {
                    self.consume_escape();
                }
                Some(_) => {}
            }
        }
    }

    fn consume_url(&mut self) -> Token {
        let mut s = String::new();
        while self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
        loop {
            match self.bump() {
                Some(')') => return Token::Url(s.into_boxed_str()),
                None => {
                    self.error(TokenError::EofInUrl);
                    return Token::Url(s.into_boxed_str());
                }
                Some(c) if is_ws(c) => {
                    while self.peek().is_some_and(is_ws) {
                        self.pos += 1;
                    }
                    match self.peek() {
                        Some(')') => {
                            self.pos += 1;
                            return Token::Url(s.into_boxed_str());
                        }
                        None => {
                            self.error(TokenError::EofInUrl);
                            return Token::Url(s.into_boxed_str());
                        }
                        Some(_) => {
                            self.consume_bad_url_remnants();
                            self.error(TokenError::BadUrl);
                            return Token::BadUrl;
                        }
                    }
                }
                Some('"') | Some('\'') | Some('(') => {
                    self.error(TokenError::BadUrl);
                    self.consume_bad_url_remnants();
                    return Token::BadUrl;
                }
                Some(c) if is_non_printable(c) => {
                    self.error(TokenError::BadUrl);
                    self.consume_bad_url_remnants();
                    return Token::BadUrl;
                }
                Some('\\') => {
                    if self.peek() != Some('\n') {
                        let c = self.consume_escape();
                        s.push(c);
                    } else {
                        self.error(TokenError::BadUrl);
                        self.consume_bad_url_remnants();
                        return Token::BadUrl;
                    }
                }
                Some(c) => s.push(c),
            }
        }
    }

    fn consume_ident_like(&mut self) -> Token {
        let name = self.consume_name();
        if self.peek() == Some('(') {
            self.pos += 1;
            if name.eq_ignore_ascii_case("url") {
                // Keep at most one whitespace before a quote (it becomes a whitespace token).
                while self.peek().is_some_and(is_ws) && self.peek_at(1).is_some_and(is_ws) {
                    self.pos += 1;
                }
                let a = self.peek();
                let b = self.peek_at(1);
                let quote = |c: Option<char>| matches!(c, Some('"') | Some('\''));
                if quote(a) || (a.is_some_and(is_ws) && quote(b)) {
                    return Token::Function(name.into_boxed_str());
                }
                return self.consume_url();
            }
            return Token::Function(name.into_boxed_str());
        }
        Token::Ident(name.into_boxed_str())
    }

    fn consume_string(&mut self, quote: char) -> Token {
        let mut s = String::new();
        loop {
            match self.peek() {
                None => {
                    self.error(TokenError::EofInString);
                    return Token::String(s.into_boxed_str());
                }
                Some(c) if c == quote => {
                    self.pos += 1;
                    return Token::String(s.into_boxed_str());
                }
                Some('\n') => {
                    self.error(TokenError::BadString);
                    return Token::BadString;
                }
                Some('\\') => {
                    self.pos += 1;
                    match self.peek() {
                        None => {}
                        Some('\n') => self.pos += 1,
                        Some(_) => {
                            let c = self.consume_escape();
                            s.push(c);
                        }
                    }
                }
                Some(c) => {
                    s.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn consume_unicode_range(&mut self) -> Token {
        // `u+` already checked; consume the `u` and `+`.
        self.pos += 2;
        let mut digits = 0u32;
        let mut start = 0u32;
        while digits < 6 {
            match self.peek().and_then(hex_val) {
                Some(h) => {
                    start = start * 16 + h;
                    self.pos += 1;
                    digits += 1;
                }
                None => break,
            }
        }
        let mut q = 0u32;
        while digits < 6 && self.peek() == Some('?') {
            self.pos += 1;
            digits += 1;
            q += 1;
        }
        if q > 0 {
            let s = start << (4 * q);
            let e = s | ((1u32 << (4 * q)) - 1);
            return Token::UnicodeRange(s, e);
        }
        let mut end = start;
        if self.peek() == Some('-') && self.peek_at(1).and_then(hex_val).is_some() {
            self.pos += 1;
            end = 0;
            let mut n = 0;
            while n < 6 {
                match self.peek().and_then(hex_val) {
                    Some(h) => {
                        end = end * 16 + h;
                        self.pos += 1;
                        n += 1;
                    }
                    None => break,
                }
            }
        }
        Token::UnicodeRange(start, end)
    }

    /// The next token, or `None` at the end of the input.
    pub fn next_token(&mut self) -> Option<Token> {
        self.consume_comments();
        let c = self.peek()?;
        let tok = match c {
            ' ' | '\t' | '\n' => {
                while self.peek().is_some_and(is_ws) {
                    self.pos += 1;
                }
                Token::Whitespace
            }
            '"' | '\'' => {
                self.pos += 1;
                self.consume_string(c)
            }
            '#' => {
                self.pos += 1;
                let a = self.peek();
                let b = self.peek_at(1);
                if a.is_some_and(is_name) || valid_escape(a, b) {
                    let id = starts_ident(a, b, self.peek_at(2));
                    let name = self.consume_name();
                    Token::Hash(name.into_boxed_str(), id)
                } else {
                    Token::Delim('#')
                }
            }
            '(' => {
                self.pos += 1;
                Token::LParen
            }
            ')' => {
                self.pos += 1;
                Token::RParen
            }
            '+' => {
                if starts_number(Some('+'), self.peek_at(1), self.peek_at(2)) {
                    self.consume_numeric()
                } else {
                    self.pos += 1;
                    Token::Delim('+')
                }
            }
            ',' => {
                self.pos += 1;
                Token::Comma
            }
            '-' => {
                let b = self.peek_at(1);
                let c2 = self.peek_at(2);
                if starts_number(Some('-'), b, c2) {
                    self.consume_numeric()
                } else if b == Some('-') && c2 == Some('>') {
                    self.pos += 3;
                    Token::Cdc
                } else if starts_ident(Some('-'), b, c2) {
                    self.consume_ident_like()
                } else {
                    self.pos += 1;
                    Token::Delim('-')
                }
            }
            '.' => {
                if starts_number(Some('.'), self.peek_at(1), None) {
                    self.consume_numeric()
                } else {
                    self.pos += 1;
                    Token::Delim('.')
                }
            }
            ':' => {
                self.pos += 1;
                Token::Colon
            }
            ';' => {
                self.pos += 1;
                Token::Semicolon
            }
            '<' => {
                if self
                    .src
                    .get(self.pos + 1..)
                    .is_some_and(|s| s.starts_with("!--"))
                {
                    self.pos += 4;
                    Token::Cdo
                } else {
                    self.pos += 1;
                    Token::Delim('<')
                }
            }
            '@' => {
                self.pos += 1;
                if starts_ident(self.peek(), self.peek_at(1), self.peek_at(2)) {
                    let name = self.consume_name();
                    Token::AtKeyword(name.into_boxed_str())
                } else {
                    Token::Delim('@')
                }
            }
            '[' => {
                self.pos += 1;
                Token::LBracket
            }
            '\\' => {
                if valid_escape(Some('\\'), self.peek_at(1)) {
                    self.consume_ident_like()
                } else {
                    self.error(TokenError::BadEscape);
                    self.pos += 1;
                    Token::Delim('\\')
                }
            }
            ']' => {
                self.pos += 1;
                Token::RBracket
            }
            '{' => {
                self.pos += 1;
                Token::LBrace
            }
            '}' => {
                self.pos += 1;
                Token::RBrace
            }
            '0'..='9' => self.consume_numeric(),
            'u' | 'U'
                if self.unicode_range
                    && self.peek_at(1) == Some('+')
                    && self
                        .peek_at(2)
                        .is_some_and(|c| c == '?' || hex_val(c).is_some()) =>
            {
                self.consume_unicode_range()
            }
            c if is_name_start(c) => self.consume_ident_like(),
            '~' | '|' | '^' | '$' | '*' if self.peek_at(1) == Some('=') => {
                self.pos += 2;
                match c {
                    '~' => Token::IncludeMatch,
                    '|' => Token::DashMatch,
                    '^' => Token::PrefixMatch,
                    '$' => Token::SuffixMatch,
                    _ => Token::SubstringMatch,
                }
            }
            '|' if self.peek_at(1) == Some('|') => {
                self.pos += 2;
                Token::Column
            }
            c => {
                self.pos += c.len_utf8();
                Token::Delim(c)
            }
        };
        Some(tok)
    }
}

impl Iterator for Tokenizer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        self.next_token()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Token> {
        let p = preprocess(s);
        Tokenizer::new(&p).collect()
    }

    #[test]
    fn basic_tokens() {
        assert_eq!(
            toks("a{b:1px}"),
            vec![
                Token::Ident("a".into()),
                Token::LBrace,
                Token::Ident("b".into()),
                Token::Colon,
                Token::Dimension(
                    Num {
                        value: 1.0,
                        is_integer: true,
                        signed: false,
                        repr: (4, 5)
                    },
                    "px".into()
                ),
                Token::RBrace
            ]
        );
    }

    #[test]
    fn unicode_range_only_when_enabled() {
        assert_eq!(toks("u+a")[0], Token::Ident("u".into()));
        let p = preprocess("u+a");
        let t: Vec<Token> = Tokenizer::new(&p).with_unicode_range(true).collect();
        assert_eq!(t, vec![Token::UnicodeRange(10, 10)]);
    }

    #[test]
    fn eof_cases_do_not_panic() {
        for s in [
            "\\", "'\\", "url(\\", "url(a", "/*", "#", "@", "-", "+", ".", "u+", "1e", "1e+",
        ] {
            let _ = toks(s);
        }
    }
}
