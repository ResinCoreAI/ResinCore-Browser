//! PDF objects (ISO 32000-1 §7.3) and the lexer that reads them from file bytes and content
//! streams.

use std::sync::Arc;

/// An indirect reference `num gen R`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ref {
    /// Object number.
    pub num: u32,
    /// Generation.
    pub generation: u16,
}

/// A PDF object. Compound values are shared, so cloning is cheap.
#[derive(Clone, Debug, PartialEq)]
pub enum Object {
    /// `null`.
    Null,
    /// `true` / `false`.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A real number.
    Real(f64),
    /// A string (literal or hex), raw bytes.
    Str(Arc<[u8]>),
    /// A name, without the slash and with `#xx` escapes decoded.
    Name(Arc<[u8]>),
    /// An array.
    Array(Arc<Vec<Object>>),
    /// A dictionary.
    Dict(Arc<Dict>),
    /// A stream: its dictionary and its raw (still encoded) bytes.
    Stream(Arc<Stream>),
    /// An indirect reference.
    Ref(Ref),
}

/// A dictionary; keys keep file order, the first of duplicate keys wins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dict(pub Vec<(Arc<[u8]>, Object)>);

/// A stream object.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    /// The stream dictionary.
    pub dict: Dict,
    /// The bytes between `stream` and `endstream`.
    pub raw: Arc<[u8]>,
}

impl Dict {
    /// The value of `key`, if present.
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        self.0.iter().find(|(k, _)| &**k == key).map(|(_, v)| v)
    }

    /// Whether `key` is present.
    pub fn has(&self, key: &[u8]) -> bool {
        self.get(key).is_some()
    }

    /// The value of the first present key in `keys` (full name, then abbreviation).
    pub fn get2(&self, keys: &[&[u8]]) -> Option<&Object> {
        keys.iter().find_map(|k| self.get(k))
    }
}

impl Object {
    /// The number, integer or real.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Object::Int(i) => Some(i as f64),
            Object::Real(r) if r.is_finite() => Some(r),
            _ => None,
        }
    }

    /// The integer (a real with no fraction counts too).
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Object::Int(i) => Some(i),
            Object::Real(r) if r.is_finite() && r.fract() == 0.0 && r.abs() < 9e15 => {
                Some(r as i64)
            }
            _ => None,
        }
    }

    /// The name's bytes.
    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Object::Name(n) => Some(n),
            _ => None,
        }
    }

    /// The string's bytes.
    pub fn as_str(&self) -> Option<&[u8]> {
        match self {
            Object::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The array's items.
    pub fn as_array(&self) -> Option<&[Object]> {
        match self {
            Object::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The dictionary (a stream's dictionary too).
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    /// The bool.
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Object::Bool(b) => Some(b),
            _ => None,
        }
    }

    /// The reference.
    pub fn as_ref(&self) -> Option<Ref> {
        match *self {
            Object::Ref(r) => Some(r),
            _ => None,
        }
    }
}

/// A lexer error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LexError {
    /// Unexpected byte or end of input.
    Syntax,
    /// Nesting deeper than the limit.
    TooDeep,
}

/// One token of a content stream or object: an object, an operator / keyword, or the end of
/// an array or dictionary that the caller is not parsing.
#[derive(Clone, Debug, PartialEq)]
pub enum Token<'a> {
    /// A complete object.
    Obj(Object),
    /// A bare keyword (`obj`, `stream`, `Tj`, …).
    Op(&'a [u8]),
}

pub(crate) fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

pub(crate) fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_regular(b: u8) -> bool {
    !is_ws(b) && !is_delim(b)
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// A cursor over PDF syntax.
#[derive(Clone, Debug)]
pub struct Lexer<'a> {
    /// The bytes.
    pub s: &'a [u8],
    /// Current offset.
    pub pos: usize,
    /// Most nesting of arrays and dictionaries.
    pub max_depth: u32,
    /// Whether `num gen R` is read as a reference (not in content streams).
    pub refs: bool,
}

impl<'a> Lexer<'a> {
    /// A lexer at `pos`.
    pub fn new(s: &'a [u8], pos: usize, max_depth: u32) -> Lexer<'a> {
        Lexer {
            s,
            pos,
            max_depth,
            refs: true,
        }
    }

    /// Skips whitespace and comments.
    pub fn skip_ws(&mut self) {
        while let Some(&b) = self.s.get(self.pos) {
            if is_ws(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(&c) = self.s.get(self.pos) {
                    if c == b'\n' || c == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Whether the input at the current position (after whitespace) starts with `kw` as a
    /// whole keyword; consumes it if so.
    pub fn keyword(&mut self, kw: &[u8]) -> bool {
        self.skip_ws();
        let end = self.pos + kw.len();
        if self.s.get(self.pos..end) == Some(kw) && self.s.get(end).is_none_or(|&b| !is_regular(b))
        {
            self.pos = end;
            true
        } else {
            false
        }
    }

    /// The next token, `None` at the end of input.
    pub fn token(&mut self) -> Option<Result<Token<'a>, LexError>> {
        self.skip_ws();
        if self.pos >= self.s.len() {
            return None;
        }
        Some(self.token_at(0))
    }

    /// The next complete object (a keyword is an error, except `true`/`false`/`null`).
    pub fn object(&mut self) -> Result<Object, LexError> {
        self.skip_ws();
        match self.token_at(0)? {
            Token::Obj(o) => Ok(o),
            Token::Op(_) => Err(LexError::Syntax),
        }
    }

    fn token_at(&mut self, depth: u32) -> Result<Token<'a>, LexError> {
        let s = self.s;
        let b = *s.get(self.pos).ok_or(LexError::Syntax)?;
        match b {
            b'/' => {
                self.pos += 1;
                Ok(Token::Obj(Object::Name(self.name().into())))
            }
            b'(' => {
                self.pos += 1;
                Ok(Token::Obj(Object::Str(self.literal().into())))
            }
            b'<' if s.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                if depth >= self.max_depth {
                    return Err(LexError::TooDeep);
                }
                let mut d = Vec::new();
                loop {
                    self.skip_ws();
                    match s.get(self.pos) {
                        None => break,
                        Some(b'>') => {
                            self.pos += 1;
                            if s.get(self.pos) == Some(&b'>') {
                                self.pos += 1;
                            }
                            break;
                        }
                        Some(b'/') => {
                            self.pos += 1;
                            let key: Arc<[u8]> = self.name().into();
                            self.skip_ws();
                            if s.get(self.pos) == Some(&b'>') {
                                // A key with no value: dropped.
                                continue;
                            }
                            if self.pos >= s.len() {
                                break;
                            }
                            let v = match self.token_at(depth + 1)? {
                                Token::Obj(o) => o,
                                Token::Op(_) => Object::Null,
                            };
                            if !d.iter().any(|(k, _): &(Arc<[u8]>, Object)| *k == key) {
                                d.push((key, v));
                            }
                        }
                        Some(_) => {
                            // Junk where a key should be: skip one token.
                            self.token_at(depth + 1)?;
                        }
                    }
                }
                Ok(Token::Obj(Object::Dict(Arc::new(Dict(d)))))
            }
            b'<' => {
                self.pos += 1;
                Ok(Token::Obj(Object::Str(self.hex_string().into())))
            }
            b'[' => {
                self.pos += 1;
                if depth >= self.max_depth {
                    return Err(LexError::TooDeep);
                }
                let mut a = Vec::new();
                loop {
                    self.skip_ws();
                    match s.get(self.pos) {
                        None => break,
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        Some(_) => match self.token_at(depth + 1)? {
                            Token::Obj(o) => a.push(o),
                            Token::Op(b"R") => {
                                // `num gen R` the number reader did not join (content mode).
                            }
                            Token::Op(_) => {}
                        },
                    }
                }
                Ok(Token::Obj(Object::Array(Arc::new(a))))
            }
            b'>' | b']' | b')' | b'{' | b'}' => {
                self.pos += 1;
                Ok(Token::Op(&s[self.pos - 1..self.pos]))
            }
            b'+' | b'-' | b'.' | b'0'..=b'9' => Ok(Token::Obj(self.number())),
            _ => {
                let start = self.pos;
                while self.pos < s.len() && is_regular(s[self.pos]) {
                    self.pos += 1;
                }
                if self.pos == start {
                    self.pos += 1;
                    return Err(LexError::Syntax);
                }
                let w = &s[start..self.pos];
                Ok(match w {
                    b"true" => Token::Obj(Object::Bool(true)),
                    b"false" => Token::Obj(Object::Bool(false)),
                    b"null" => Token::Obj(Object::Null),
                    _ => Token::Op(w),
                })
            }
        }
    }

    fn name(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(&b) = self.s.get(self.pos) {
            if !is_regular(b) {
                break;
            }
            self.pos += 1;
            if b == b'#'
                && let (Some(h), Some(l)) = (
                    self.s.get(self.pos).copied().and_then(hex),
                    self.s.get(self.pos + 1).copied().and_then(hex),
                )
            {
                out.push(h << 4 | l);
                self.pos += 2;
                continue;
            }
            out.push(b);
        }
        out
    }

    fn literal(&mut self) -> Vec<u8> {
        let s = self.s;
        let mut out = Vec::new();
        let mut nest = 0u32;
        while let Some(&b) = s.get(self.pos) {
            self.pos += 1;
            match b {
                b'(' => {
                    nest += 1;
                    out.push(b);
                }
                b')' => {
                    if nest == 0 {
                        break;
                    }
                    nest -= 1;
                    out.push(b);
                }
                b'\\' => {
                    let Some(&e) = s.get(self.pos) else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if s.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match s.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        _ => out.push(e),
                    }
                }
                b'\r' => {
                    // End-of-line in a string is a single LF.
                    if s.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                _ => out.push(b),
            }
        }
        out
    }

    fn hex_string(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut hi: Option<u8> = None;
        while let Some(&b) = self.s.get(self.pos) {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            if let Some(v) = hex(b) {
                match hi.take() {
                    Some(h) => out.push(h << 4 | v),
                    None => hi = Some(v),
                }
            }
        }
        if let Some(h) = hi {
            out.push(h << 4);
        }
        out
    }

    fn number(&mut self) -> Object {
        let s = self.s;
        let start = self.pos;
        let mut neg = false;
        // PDF writers emit oddities like `--5` or `-.5` or `5.`; be lenient.
        while let Some(&b) = s.get(self.pos) {
            match b {
                b'-' => neg = !neg,
                b'+' => {}
                _ => break,
            }
            self.pos += 1;
        }
        let mut int: i64 = 0;
        let mut overflow = false;
        let mut digits = 0;
        while let Some(&b @ b'0'..=b'9') = s.get(self.pos) {
            int = match int
                .checked_mul(10)
                .and_then(|v| v.checked_add(i64::from(b - b'0')))
            {
                Some(v) => v,
                None => {
                    overflow = true;
                    int
                }
            };
            digits += 1;
            self.pos += 1;
        }
        let real = s.get(self.pos) == Some(&b'.');
        if real || overflow {
            let mut v = 0f64;
            for &b in &s[start..self.pos] {
                if b.is_ascii_digit() {
                    v = v * 10.0 + f64::from(b - b'0');
                }
            }
            if real {
                self.pos += 1;
                let mut scale = 0.1;
                while let Some(&b @ b'0'..=b'9') = s.get(self.pos) {
                    v += f64::from(b - b'0') * scale;
                    scale *= 0.1;
                    self.pos += 1;
                }
            }
            // Trailing junk such as a second `.` or `-` inside a number: skip it.
            while s
                .get(self.pos)
                .is_some_and(|&b| matches!(b, b'.' | b'-' | b'0'..=b'9'))
            {
                self.pos += 1;
            }
            return Object::Real(if neg { -v } else { v });
        }
        if digits == 0 {
            return Object::Int(0);
        }
        let v = if neg { -int } else { int };
        if self.refs && !neg && (0..=u32::MAX as i64).contains(&v) {
            // `num gen R`?
            let save = self.pos;
            let mut p = self.pos;
            let ws = |p: &mut usize| {
                let before = *p;
                while s.get(*p).is_some_and(|&b| is_ws(b)) {
                    *p += 1;
                }
                *p > before
            };
            if ws(&mut p) {
                let gs = p;
                while s.get(p).is_some_and(u8::is_ascii_digit) {
                    p += 1;
                }
                if p > gs && p - gs <= 5 && ws(&mut p) && s.get(p) == Some(&b'R') {
                    let after = s.get(p + 1);
                    if after.is_none_or(|&b| !is_regular(b)) {
                        let generation = std::str::from_utf8(&s[gs..p])
                            .ok()
                            .and_then(|t| t.trim().parse::<u32>().ok())
                            .unwrap_or(0);
                        self.pos = p + 1;
                        return Object::Ref(Ref {
                            num: v as u32,
                            generation: generation.min(u32::from(u16::MAX)) as u16,
                        });
                    }
                }
            }
            self.pos = save;
        }
        Object::Int(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Object {
        Lexer::new(s.as_bytes(), 0, 16).object().unwrap()
    }

    #[test]
    fn objects() {
        assert_eq!(parse("  42 "), Object::Int(42));
        assert_eq!(parse("-.5"), Object::Real(-0.5));
        assert_eq!(parse("/A#20B"), Object::Name(b"A B".as_slice().into()));
        assert_eq!(
            parse(r"(a\(b\)\n\101(c))"),
            Object::Str(b"a(b)\nA(c)".as_slice().into())
        );
        assert_eq!(parse("<48 65 6>"), Object::Str(b"He`".as_slice().into()));
        assert_eq!(
            parse("12 0 R"),
            Object::Ref(Ref {
                num: 12,
                generation: 0
            })
        );
        let d = parse("<< /Type /Page /Kids [1 0 R 2 0 R] /N 3 /Empty >>");
        let d = d.as_dict().unwrap();
        assert_eq!(d.get(b"Type").unwrap().as_name(), Some(&b"Page"[..]));
        assert_eq!(d.get(b"Kids").unwrap().as_array().unwrap().len(), 2);
        assert_eq!(d.get(b"N"), Some(&Object::Int(3)));
        // `1 0 0 RG` is not a reference when the R is part of a word.
        let mut l = Lexer::new(b"1 0 0 RG", 0, 16);
        assert_eq!(l.object().unwrap(), Object::Int(1));
    }

    #[test]
    fn nesting_is_limited() {
        let deep = "[".repeat(100);
        assert_eq!(
            Lexer::new(deep.as_bytes(), 0, 16).object(),
            Err(LexError::TooDeep)
        );
        let mut l = Lexer::new(b"q 1 0 0 1 5 5 cm BT", 0, 16);
        l.refs = false;
        let mut ops = 0;
        while let Some(t) = l.token() {
            if let Ok(Token::Op(_)) = t {
                ops += 1;
            }
        }
        assert_eq!(ops, 3);
    }
}
