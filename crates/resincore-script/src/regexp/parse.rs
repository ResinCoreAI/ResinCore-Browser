//! Pattern parser (ECMA-262 §22.2.1 with the Annex B.1.2 grammar when `u` is off).

use super::charset::{self, CharSet, MAX_CP};
use super::{Flags, MAX_DEPTH, MAX_GROUPS};

/// Pattern syntax tree.
#[derive(Debug)]
pub(crate) enum Node {
    Empty,
    /// One character (code point with `u`, code unit without).
    Char(u32),
    /// `.`
    Dot,
    /// A character class: the set and whether it is inverted.
    Class(CharSet, bool),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    /// A group; `Some(n)` captures into group `n` (1-based).
    Group(Option<u32>, Box<Node>),
    Repeat {
        body: Box<Node>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        /// Groups `first_cap..end_cap` are inside the body.
        first_cap: u32,
        end_cap: u32,
    },
    Start,
    End,
    WordBoundary(bool),
    Look {
        ahead: bool,
        negate: bool,
        body: Box<Node>,
    },
    BackRef(u32),
    /// `\k<name>`, resolved after parsing.
    NamedRef(Vec<u16>),
}

pub(crate) struct Parsed {
    pub(crate) node: Node,
    /// Number of capturing groups (without group 0).
    pub(crate) groups: u32,
    /// Group names with their group numbers, in order.
    pub(crate) names: Vec<(Vec<u16>, u32)>,
}

pub(crate) type PResult<T> = Result<T, String>;

struct Parser<'a> {
    src: &'a [u32],
    pos: usize,
    flags: Flags,
    /// Total capturing groups, counted before parsing (for `\N` decisions).
    total_groups: u32,
    has_named: bool,
    groups: u32,
    names: Vec<(Vec<u16>, u32)>,
    depth: u32,
}

/// Parse `pattern` (UTF-16) with `flags`.
pub(crate) fn parse(pattern: &[u16], flags: Flags) -> PResult<Parsed> {
    let src: Vec<u32> = if flags.unicode {
        decode_utf16(pattern)
    } else {
        pattern.iter().map(|&u| u32::from(u)).collect()
    };
    let (total_groups, has_named) = prescan(&src);
    if total_groups > MAX_GROUPS {
        return Err("too many capturing groups".into());
    }
    let mut p = Parser {
        src: &src,
        pos: 0,
        flags,
        total_groups,
        has_named,
        groups: 0,
        names: Vec::new(),
        depth: 0,
    };
    let mut node = p.disjunction()?;
    if p.pos < src.len() {
        return Err(if src[p.pos] == u32::from(b')') {
            "unmatched ')'".into()
        } else {
            "unexpected character".into()
        });
    }
    resolve_names(&mut node, &p.names)?;
    Ok(Parsed {
        node,
        groups: p.groups,
        names: p.names,
    })
}

pub(crate) fn decode_utf16(units: &[u16]) -> Vec<u32> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u)
            && let Some(&l) = units.get(i + 1)
            && (0xDC00..0xE000).contains(&l)
        {
            out.push(0x10000 + ((u32::from(u) - 0xD800) << 10) + (u32::from(l) - 0xDC00));
            i += 2;
            continue;
        }
        out.push(u32::from(u));
        i += 1;
    }
    out
}

/// Count capturing groups and see whether any is named.
fn prescan(src: &[u32]) -> (u32, bool) {
    let mut n = 0u32;
    let mut named = false;
    let mut i = 0;
    let mut class = false;
    while i < src.len() {
        let c = src[i];
        if c == u32::from(b'\\') {
            i += 2;
            continue;
        }
        if class {
            if c == u32::from(b']') {
                class = false;
            }
        } else if c == u32::from(b'[') {
            class = true;
        } else if c == u32::from(b'(') {
            if src.get(i + 1) != Some(&u32::from(b'?')) {
                n = n.saturating_add(1);
            } else if src.get(i + 2) == Some(&u32::from(b'<'))
                && !matches!(src.get(i + 3), Some(&c) if c == u32::from(b'=') || c == u32::from(b'!'))
            {
                n = n.saturating_add(1);
                named = true;
            }
        }
        i += 1;
    }
    (n, named)
}

fn resolve_names(node: &mut Node, names: &[(Vec<u16>, u32)]) -> PResult<()> {
    match node {
        Node::NamedRef(name) => {
            let Some((_, g)) = names.iter().find(|(n, _)| n == name) else {
                return Err("invalid named reference".into());
            };
            *node = Node::BackRef(*g);
        }
        Node::Seq(v) | Node::Alt(v) => {
            for n in v {
                resolve_names(n, names)?;
            }
        }
        Node::Group(_, b) | Node::Look { body: b, .. } | Node::Repeat { body: b, .. } => {
            resolve_names(b, names)?;
        }
        _ => {}
    }
    Ok(())
}

const fn ch(b: u8) -> u32 {
    b as u32
}

fn is_syntax_char(c: u32) -> bool {
    matches!(
        c,
        0x5E | 0x24
            | 0x5C
            | 0x2E
            | 0x2A
            | 0x2B
            | 0x3F
            | 0x28
            | 0x29
            | 0x5B
            | 0x5D
            | 0x7B
            | 0x7D
            | 0x7C
    )
}

fn hex_val(c: u32) -> Option<u32> {
    char::from_u32(c).and_then(|c| c.to_digit(16))
}

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, k: usize) -> Option<u32> {
        self.src.get(self.pos + k).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(ch(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn named_mode(&self) -> bool {
        self.flags.unicode || self.has_named
    }

    fn disjunction(&mut self) -> PResult<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("regular expression is nested too deeply".into());
        }
        let mut alts = vec![self.alternative()?];
        while self.eat(b'|') {
            alts.push(self.alternative()?);
        }
        self.depth -= 1;
        Ok(if alts.len() == 1 {
            alts.pop().unwrap_or(Node::Empty)
        } else {
            Node::Alt(alts)
        })
    }

    fn alternative(&mut self) -> PResult<Node> {
        let mut terms = Vec::new();
        while let Some(c) = self.peek() {
            if c == ch(b'|') || c == ch(b')') {
                break;
            }
            terms.push(self.term()?);
        }
        Ok(match terms.len() {
            0 => Node::Empty,
            1 => terms.pop().unwrap_or(Node::Empty),
            _ => Node::Seq(terms),
        })
    }

    fn term(&mut self) -> PResult<Node> {
        let start_groups = self.groups;
        let c = self.peek().unwrap_or(0);
        // Assertions.
        let mut quantifiable = true;
        let atom = match c {
            0x5E => {
                self.pos += 1;
                return Ok(Node::Start);
            }
            0x24 => {
                self.pos += 1;
                return Ok(Node::End);
            }
            0x5C if matches!(self.peek_at(1), Some(0x62 | 0x42)) => {
                let neg = self.peek_at(1) == Some(ch(b'B'));
                self.pos += 2;
                return Ok(Node::WordBoundary(neg));
            }
            0x28 if self.peek_at(1) == Some(ch(b'?')) => {
                let (ahead, negate, len) = match (self.peek_at(2), self.peek_at(3)) {
                    (Some(0x3D), _) => (true, false, 3),
                    (Some(0x21), _) => (true, true, 3),
                    (Some(0x3C), Some(0x3D)) => (false, false, 4),
                    (Some(0x3C), Some(0x21)) => (false, true, 4),
                    _ => (true, false, 0),
                };
                if len > 0 {
                    self.pos += len;
                    let body = self.disjunction()?;
                    if !self.eat(b')') {
                        return Err("unterminated group".into());
                    }
                    let n = Node::Look {
                        ahead,
                        negate,
                        body: Box::new(body),
                    };
                    // Annex B: lookaheads are quantifiable without `u`.
                    if !ahead || self.flags.unicode {
                        if self.at_quantifier() {
                            return Err("nothing to repeat".into());
                        }
                        return Ok(n);
                    }
                    quantifiable = true;
                    n
                } else {
                    self.atom()?
                }
            }
            _ => self.atom()?,
        };
        if !quantifiable {
            return Ok(atom);
        }
        self.quantifier(atom, start_groups)
    }

    fn at_quantifier(&mut self) -> bool {
        match self.peek() {
            Some(0x2A | 0x2B | 0x3F) => true,
            Some(0x7B) => {
                let save = self.pos;
                let r = self.braced_quantifier().ok().flatten().is_some();
                self.pos = save;
                r
            }
            _ => false,
        }
    }

    /// `{n}`, `{n,}`, `{n,m}`; `Ok(None)` (position unchanged) when the text is not one.
    fn braced_quantifier(&mut self) -> PResult<Option<(u32, Option<u32>)>> {
        let save = self.pos;
        self.pos += 1;
        let Some(min) = self.decimal() else {
            self.pos = save;
            return Ok(None);
        };
        let max = if self.eat(b',') {
            if self.peek() == Some(ch(b'}')) {
                None
            } else if let Some(m) = self.decimal() {
                Some(m)
            } else {
                self.pos = save;
                return Ok(None);
            }
        } else {
            Some(min)
        };
        if !self.eat(b'}') {
            self.pos = save;
            return Ok(None);
        }
        if let Some(m) = max
            && m < min
        {
            return Err("numbers out of order in {} quantifier".into());
        }
        Ok(Some((min, max)))
    }

    /// Decimal digits, saturating at `u32::MAX`.
    fn decimal(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut v: u32 = 0;
        while let Some(c) = self.peek() {
            if !(ch(b'0')..=ch(b'9')).contains(&c) {
                break;
            }
            v = v.saturating_mul(10).saturating_add(c - ch(b'0'));
            self.pos += 1;
        }
        (self.pos > start).then_some(v)
    }

    fn quantifier(&mut self, atom: Node, first_cap: u32) -> PResult<Node> {
        let (min, max) = match self.peek() {
            Some(0x2A) => {
                self.pos += 1;
                (0, None)
            }
            Some(0x2B) => {
                self.pos += 1;
                (1, None)
            }
            Some(0x3F) => {
                self.pos += 1;
                (0, Some(1))
            }
            Some(0x7B) => match self.braced_quantifier()? {
                Some(q) => q,
                None => {
                    if self.flags.unicode {
                        return Err("incomplete quantifier".into());
                    }
                    return Ok(atom);
                }
            },
            _ => return Ok(atom),
        };
        let greedy = !self.eat(b'?');
        Ok(Node::Repeat {
            body: Box::new(atom),
            min,
            max,
            greedy,
            first_cap: first_cap + 1,
            end_cap: self.groups + 1,
        })
    }

    fn atom(&mut self) -> PResult<Node> {
        let Some(c) = self.peek() else {
            return Err("unexpected end of pattern".into());
        };
        match c {
            0x2E => {
                self.pos += 1;
                Ok(Node::Dot)
            }
            0x28 => self.group(),
            0x5B => self.class(),
            0x5C => self.atom_escape(),
            0x2A | 0x2B | 0x3F => Err("nothing to repeat".into()),
            0x7B => {
                if self.flags.unicode || self.at_quantifier() {
                    return Err("nothing to repeat".into());
                }
                self.pos += 1;
                Ok(Node::Char(c))
            }
            0x7D | 0x5D if self.flags.unicode => Err("lone quantifier brackets".into()),
            _ => {
                self.pos += 1;
                Ok(Node::Char(c))
            }
        }
    }

    fn group(&mut self) -> PResult<Node> {
        self.pos += 1;
        let capture = if self.eat(b'?') {
            if self.eat(b':') {
                None
            } else if self.eat(b'<') {
                let name = self.group_name()?;
                if self.names.iter().any(|(n, _)| *n == name) {
                    return Err("duplicate capture group name".into());
                }
                self.groups += 1;
                self.names.push((name, self.groups));
                Some(self.groups)
            } else {
                return Err("invalid group".into());
            }
        } else {
            self.groups += 1;
            Some(self.groups)
        };
        let body = self.disjunction()?;
        if !self.eat(b')') {
            return Err("unterminated group".into());
        }
        Ok(Node::Group(capture, Box::new(body)))
    }

    /// `GroupName` after `<`, through `>`, as UTF-16.
    fn group_name(&mut self) -> PResult<Vec<u16>> {
        let mut out: Vec<u16> = Vec::new();
        let mut first = true;
        loop {
            let Some(mut c) = self.peek() else {
                return Err("invalid capture group name".into());
            };
            if c == ch(b'>') {
                self.pos += 1;
                break;
            }
            self.pos += 1;
            if c == ch(b'\\') {
                if !self.eat(b'u') {
                    return Err("invalid capture group name".into());
                }
                c = self
                    .unicode_escape_body(true)
                    .ok_or("invalid Unicode escape in group name")?;
            } else if !self.flags.unicode
                && (0xD800..0xDC00).contains(&c)
                && let Some(l) = self.peek()
                && (0xDC00..0xE000).contains(&l)
            {
                // Names are always read by code point.
                self.pos += 1;
                c = 0x10000 + ((c - 0xD800) << 10) + (l - 0xDC00);
            }
            let ok = char::from_u32(c).is_some_and(|ch| {
                if first {
                    crate::unicode::is_id_start(ch)
                } else {
                    crate::unicode::is_id_continue(ch)
                }
            });
            if !ok {
                return Err("invalid capture group name".into());
            }
            first = false;
            push_utf16(&mut out, c);
        }
        if out.is_empty() {
            return Err("invalid capture group name".into());
        }
        Ok(out)
    }

    /// After `\u`: `XXXX`, a surrogate pair `XXXX\uXXXX`, or `{X…}` (when `braces`).
    fn unicode_escape_body(&mut self, braces: bool) -> Option<u32> {
        let save = self.pos;
        if braces && self.eat(b'{') {
            let mut v: u32 = 0;
            let mut n = 0;
            while let Some(d) = self.peek().and_then(hex_val) {
                v = v.saturating_mul(16).saturating_add(d);
                n += 1;
                self.pos += 1;
            }
            if n == 0 || v > MAX_CP || !self.eat(b'}') {
                self.pos = save;
                return None;
            }
            return Some(v);
        }
        let v = self.hex4()?;
        if braces && (0xD800..0xDC00).contains(&v) {
            let s2 = self.pos;
            if self.eat(b'\\')
                && self.eat(b'u')
                && let Some(l) = self.hex4()
                && (0xDC00..0xE000).contains(&l)
            {
                return Some(0x10000 + ((v - 0xD800) << 10) + (l - 0xDC00));
            }
            self.pos = s2;
        }
        Some(v)
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut v = 0;
        for k in 0..4 {
            v = v * 16 + self.peek_at(k).and_then(hex_val)?;
        }
        self.pos += 4;
        Some(v)
    }

    fn atom_escape(&mut self) -> PResult<Node> {
        self.pos += 1;
        let Some(c) = self.peek() else {
            return Err("\\ at end of pattern".into());
        };
        // Back references.
        if (ch(b'1')..=ch(b'9')).contains(&c) {
            let save = self.pos;
            let n = self.decimal().unwrap_or(0);
            if n <= self.total_groups {
                return Ok(Node::BackRef(n));
            }
            if self.flags.unicode {
                return Err("invalid escape".into());
            }
            self.pos = save;
            if c >= ch(b'8') {
                self.pos += 1;
                return Ok(Node::Char(c));
            }
            return Ok(Node::Char(self.legacy_octal()));
        }
        if c == ch(b'k') {
            if self.named_mode() {
                self.pos += 1;
                if !self.eat(b'<') {
                    return Err("invalid named reference".into());
                }
                let name = self.group_name()?;
                return Ok(Node::NamedRef(name));
            }
            self.pos += 1;
            return Ok(Node::Char(c));
        }
        if let Some(set) = self.class_escape()? {
            return Ok(set);
        }
        let v = self.character_escape(false)?;
        Ok(Node::Char(v))
    }

    /// Legacy octal escape (Annex B): up to three digits, value ≤ 0o377.
    fn legacy_octal(&mut self) -> u32 {
        let mut v = 0;
        let mut n = 0;
        while let Some(c) = self.peek() {
            if !(ch(b'0')..=ch(b'7')).contains(&c) || n == 3 {
                break;
            }
            let nv = v * 8 + (c - ch(b'0'));
            if nv > 0o377 {
                break;
            }
            v = nv;
            n += 1;
            self.pos += 1;
        }
        v
    }

    /// `\d \D \s \S \w \W \p{…} \P{…}` (at the letter); `None` when not one.
    fn class_escape(&mut self) -> PResult<Option<Node>> {
        let Some((set, inv)) = self.class_escape_set()? else {
            return Ok(None);
        };
        Ok(Some(Node::Class(set, inv)))
    }

    fn class_escape_set(&mut self) -> PResult<Option<(CharSet, bool)>> {
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let ui = self.flags.unicode && self.flags.ignore_case;
        let r = match c {
            0x64 => (charset::digits(), false),
            0x44 => (charset::digits(), true),
            0x73 => (charset::spaces(), false),
            0x53 => (charset::spaces(), true),
            0x77 => (charset::word_chars(ui), false),
            0x57 => (charset::word_chars(ui), true),
            0x70 | 0x50 if self.flags.unicode => {
                self.pos += 1;
                let set = self.property_escape()?;
                return Ok(Some((set, c == ch(b'P'))));
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(r))
    }

    /// `{Name}` or `{Name=Value}` after `\p`.
    fn property_escape(&mut self) -> PResult<CharSet> {
        if !self.eat(b'{') {
            return Err("invalid property name".into());
        }
        let mut name = String::new();
        let mut value: Option<String> = None;
        loop {
            let Some(c) = self.peek() else {
                return Err("invalid property name".into());
            };
            self.pos += 1;
            if c == ch(b'}') {
                break;
            }
            let is_name_char =
                char::from_u32(c).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if c == ch(b'=') && value.is_none() {
                value = Some(String::new());
                continue;
            }
            if !is_name_char {
                return Err("invalid property name".into());
            }
            let chr = char::from_u32(c).unwrap_or('?');
            match &mut value {
                Some(v) => v.push(chr),
                None => name.push(chr),
            }
        }
        if name.is_empty() || value.as_ref().is_some_and(String::is_empty) {
            return Err("invalid property name".into());
        }
        charset::property(&name, value.as_deref()).ok_or_else(|| "invalid property name".into())
    }

    /// `CharacterEscape` at the character after `\`; `in_class` allows `\b` and `\-`.
    fn character_escape(&mut self, in_class: bool) -> PResult<u32> {
        let Some(c) = self.peek() else {
            return Err("\\ at end of pattern".into());
        };
        self.pos += 1;
        let v = match c {
            0x66 => 0x0C,
            0x6E => 0x0A,
            0x72 => 0x0D,
            0x74 => 0x09,
            0x76 => 0x0B,
            0x62 if in_class => 0x08,
            0x2D if in_class && self.flags.unicode => 0x2D,
            0x63 => {
                if let Some(l) = self.peek()
                    && (char::from_u32(l).is_some_and(|x| x.is_ascii_alphabetic())
                        || (in_class
                            && !self.flags.unicode
                            && (char::from_u32(l).is_some_and(|x| x.is_ascii_digit())
                                || l == ch(b'_'))))
                {
                    self.pos += 1;
                    l % 32
                } else {
                    if self.flags.unicode {
                        return Err("invalid unicode escape".into());
                    }
                    // `\c` stays a backslash; the `c` is read again.
                    self.pos -= 1;
                    0x5C
                }
            }
            0x30 if !self
                .peek()
                .is_some_and(|d| (ch(b'0')..=ch(b'9')).contains(&d)) =>
            {
                0
            }
            0x30..=0x39 => {
                if self.flags.unicode {
                    return Err("invalid decimal escape".into());
                }
                if c >= ch(b'8') {
                    c
                } else {
                    self.pos -= 1;
                    self.legacy_octal()
                }
            }
            0x78 => {
                if let (Some(a), Some(b)) = (
                    self.peek().and_then(hex_val),
                    self.peek_at(1).and_then(hex_val),
                ) {
                    self.pos += 2;
                    a * 16 + b
                } else if self.flags.unicode {
                    return Err("invalid escape".into());
                } else {
                    c
                }
            }
            0x75 => match self.unicode_escape_body(self.flags.unicode) {
                Some(v) => v,
                None if self.flags.unicode => return Err("invalid unicode escape".into()),
                None => c,
            },
            _ => {
                if self.flags.unicode {
                    if is_syntax_char(c) || c == ch(b'/') {
                        c
                    } else {
                        return Err("invalid escape".into());
                    }
                } else if c == ch(b'k') && self.has_named {
                    return Err("invalid named reference".into());
                } else {
                    c
                }
            }
        };
        Ok(v)
    }

    fn class(&mut self) -> PResult<Node> {
        self.pos += 1;
        let invert = self.eat(b'^');
        let mut set = CharSet::new();
        loop {
            let Some(c) = self.peek() else {
                return Err("unterminated character class".into());
            };
            if c == ch(b']') {
                self.pos += 1;
                break;
            }
            let a = self.class_atom()?;
            if self.peek() == Some(ch(b'-'))
                && self.peek_at(1) != Some(ch(b']'))
                && self.peek_at(1).is_some()
            {
                self.pos += 1;
                let b = self.class_atom()?;
                match (a, b) {
                    (ClassAtom::Char(x), ClassAtom::Char(y)) => {
                        if x > y {
                            return Err("range out of order in character class".into());
                        }
                        set.add(x, y);
                    }
                    (a, b) => {
                        if self.flags.unicode {
                            return Err("invalid character class".into());
                        }
                        // Annex B: a class escape in a range is a union with `-`.
                        a.add_to(&mut set);
                        set.add(ch(b'-'), ch(b'-'));
                        b.add_to(&mut set);
                    }
                }
            } else {
                a.add_to(&mut set);
            }
        }
        set.normalize();
        Ok(Node::Class(set, invert))
    }

    fn class_atom(&mut self) -> PResult<ClassAtom> {
        let Some(c) = self.peek() else {
            return Err("unterminated character class".into());
        };
        if c != ch(b'\\') {
            self.pos += 1;
            return Ok(ClassAtom::Char(c));
        }
        self.pos += 1;
        if let Some((s, inv)) = self.class_escape_set()? {
            let max = if self.flags.unicode { MAX_CP } else { 0xFFFF };
            return Ok(ClassAtom::Set(if inv { s.complement(max) } else { s }));
        }
        // Annex B: `\c` inside a class with a non-letter stays `\`.
        let v = self.character_escape(true)?;
        Ok(ClassAtom::Char(v))
    }
}

enum ClassAtom {
    Char(u32),
    Set(CharSet),
}

impl ClassAtom {
    fn add_to(self, set: &mut CharSet) {
        match self {
            ClassAtom::Char(c) => set.add(c, c),
            ClassAtom::Set(s) => set.add_set(&s),
        }
    }
}

pub(crate) fn push_utf16(out: &mut Vec<u16>, c: u32) {
    if c >= 0x10000 {
        let v = c - 0x10000;
        out.push(0xD800 + (v >> 10) as u16);
        out.push(0xDC00 + (v & 0x3FF) as u16);
    } else {
        out.push(c as u16);
    }
}
