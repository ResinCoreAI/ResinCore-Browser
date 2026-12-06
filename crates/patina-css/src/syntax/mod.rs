//! CSS Syntax Level 3: tokenizer and the generic parsing algorithms (§5).
//!
//! The parser builds a **flat** component-value tree: a `Vec<Item>` where a block or function
//! is one [`Item::Block`] followed by its contents, and `end` is the index one past its last
//! descendant. Siblings are therefore contiguous, a run of siblings is a plain index range,
//! and nothing (building, walking, dropping) recurses over nesting depth.
//!
//! The entry points mirror the Syntax "parse a …" functions that css-parsing-tests checks.
//! [`crate::parse_stylesheet`] uses the same machinery and then interprets the rules.

pub mod tokenizer;

use std::borrow::Cow;

pub use tokenizer::{Num, Token, TokenError, Tokenizer, preprocess};

/// Kind of a block in the flat tree.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockKind {
    /// A function (`name(` … `)`).
    Function(Box<str>),
    /// `(` … `)`.
    Paren,
    /// `[` … `]`.
    Bracket,
    /// `{` … `}`.
    Brace,
}

/// One entry of the flat component-value tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A preserved token (never an opening token; a closing token here is unmatched).
    Token(Token),
    /// A block or function; its contents are the items `index + 1 .. end`.
    Block {
        /// The block kind.
        kind: BlockKind,
        /// One past the last item of the contents.
        end: u32,
    },
}

impl Item {
    /// The token, if this is a token.
    pub fn token(&self) -> Option<&Token> {
        match self {
            Item::Token(t) => Some(t),
            Item::Block { .. } => None,
        }
    }

    /// `true` for a whitespace token.
    pub fn is_ws(&self) -> bool {
        matches!(self, Item::Token(Token::Whitespace))
    }
}

/// Index of the next sibling of `items[i]`.
#[inline]
pub fn next_sibling(items: &[Item], i: usize) -> usize {
    match items.get(i) {
        Some(Item::Block { end, .. }) => (*end as usize).max(i + 1),
        _ => i + 1,
    }
}

/// Iterator over the sibling indices in `start..end`.
pub fn siblings(items: &[Item], start: usize, end: usize) -> Siblings<'_> {
    Siblings {
        items,
        pos: start,
        end: end.min(items.len()),
    }
}

/// See [`siblings`].
#[derive(Clone)]
pub struct Siblings<'a> {
    items: &'a [Item],
    pos: usize,
    end: usize,
}

impl Iterator for Siblings<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.pos >= self.end {
            return None;
        }
        let i = self.pos;
        self.pos = next_sibling(self.items, i).min(self.end);
        Some(i)
    }
}

/// Range of the contents of the block at `i` (empty for tokens).
pub fn block_contents(items: &[Item], i: usize) -> (usize, usize) {
    match items.get(i) {
        Some(Item::Block { end, .. }) => (i + 1, (*end as usize).clamp(i + 1, items.len())),
        _ => (i + 1, i + 1),
    }
}

/// Build the flat tree from preprocessed text. `max_items` bounds the output (later tokens are
/// dropped and `truncated` is set).
pub(crate) fn build_tree(
    src: &str,
    unicode_range: bool,
    max_items: usize,
    max_errors: usize,
) -> (Vec<Item>, Vec<(TokenError, u32)>, bool) {
    let mut tz = Tokenizer::new(src)
        .with_unicode_range(unicode_range)
        .with_max_errors(max_errors);
    let mut items: Vec<Item> = Vec::new();
    // (index of the open block, expected closing token)
    let mut open: Vec<(usize, Token)> = Vec::new();
    let mut truncated = false;
    while let Some(tok) = tz.next_token() {
        if items.len() >= max_items {
            truncated = true;
            break;
        }
        let kind = match tok {
            Token::Function(name) => Some((BlockKind::Function(name), Token::RParen)),
            Token::LParen => Some((BlockKind::Paren, Token::RParen)),
            Token::LBracket => Some((BlockKind::Bracket, Token::RBracket)),
            Token::LBrace => Some((BlockKind::Brace, Token::RBrace)),
            Token::RParen | Token::RBracket | Token::RBrace
                if open.last().is_some_and(|(_, c)| *c == tok) =>
            {
                if let Some((i, _)) = open.pop() {
                    let end = items.len() as u32;
                    if let Some(Item::Block { end: e, .. }) = items.get_mut(i) {
                        *e = end;
                    }
                }
                continue;
            }
            other => {
                items.push(Item::Token(other));
                continue;
            }
        };
        if let Some((kind, close)) = kind {
            open.push((items.len(), close));
            items.push(Item::Block { kind, end: 0 });
        }
    }
    let end = items.len() as u32;
    for (i, _) in open {
        if let Some(Item::Block { end: e, .. }) = items.get_mut(i) {
            *e = end;
        }
    }
    (items, tz.take_errors(), truncated)
}

/// A generic syntax node produced by the rule-level algorithms. Ranges index the item list.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// An at-rule: name, prelude range, index of the `{}` block item if any.
    AtRule {
        /// Name without `@`.
        name: Box<str>,
        /// Prelude item range.
        prelude: (u32, u32),
        /// Index of the block item.
        block: Option<u32>,
    },
    /// A qualified rule: prelude range and index of the `{}` block item.
    QualifiedRule {
        /// Prelude item range.
        prelude: (u32, u32),
        /// Index of the block item.
        block: u32,
    },
    /// A declaration: name, value range (`!important` removed), important flag.
    Declaration {
        /// Property name as written.
        name: Box<str>,
        /// Value item range.
        value: (u32, u32),
        /// `!important` was present.
        important: bool,
    },
    /// A parse error at this point.
    Error(SyntaxError),
}

/// Errors reported by the generic parsing entry points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    /// Nothing but whitespace.
    Empty,
    /// The input did not form the expected construct.
    Invalid,
    /// Something followed the construct.
    ExtraInput,
}

/// Result of a generic parse: the preprocessed source, the flat items and the nodes.
#[derive(Clone, Debug)]
pub struct Parsed<'a> {
    /// The preprocessed source; [`Num::repr`] ranges index it.
    pub source: Cow<'a, str>,
    /// The flat component-value tree.
    pub items: Vec<Item>,
    /// Tokenizer errors with byte offsets.
    pub token_errors: Vec<(TokenError, u32)>,
}

fn tree(css: &str, unicode_range: bool) -> Parsed<'_> {
    let source = preprocess(css);
    let (items, token_errors, _) = build_tree(&source, unicode_range, usize::MAX, 1000);
    Parsed {
        source,
        items,
        token_errors,
    }
}

fn skip_ws(items: &[Item], mut i: usize, end: usize) -> usize {
    while i < end && items.get(i).is_some_and(Item::is_ws) {
        i += 1;
    }
    i
}

fn is_tok(items: &[Item], i: usize, t: &Token) -> bool {
    matches!(items.get(i), Some(Item::Token(x)) if x == t)
}

fn is_brace_block(items: &[Item], i: usize) -> bool {
    matches!(
        items.get(i),
        Some(Item::Block {
            kind: BlockKind::Brace,
            ..
        })
    )
}

/// Consume an at-rule starting at the at-keyword item `i`; returns the node and the next index.
pub(crate) fn consume_at_rule(items: &[Item], i: usize, end: usize) -> (Node, usize) {
    let name = match items.get(i) {
        Some(Item::Token(Token::AtKeyword(n))) => n.clone(),
        _ => Box::from(""),
    };
    let start = i + 1;
    let mut j = start;
    while j < end {
        if is_tok(items, j, &Token::Semicolon) {
            return (
                Node::AtRule {
                    name,
                    prelude: (start as u32, j as u32),
                    block: None,
                },
                j + 1,
            );
        }
        if is_brace_block(items, j) {
            let next = next_sibling(items, j);
            return (
                Node::AtRule {
                    name,
                    prelude: (start as u32, j as u32),
                    block: Some(j as u32),
                },
                next,
            );
        }
        j = next_sibling(items, j);
    }
    (
        Node::AtRule {
            name,
            prelude: (start as u32, end as u32),
            block: None,
        },
        end,
    )
}

/// Consume a qualified rule starting at `i`. In `nested` mode a `;` ends it with an error (the
/// `;` is consumed). Returns `None` (error) at EOF.
pub(crate) fn consume_qualified_rule(
    items: &[Item],
    i: usize,
    end: usize,
    nested: bool,
) -> (Option<Node>, usize) {
    let mut j = i;
    while j < end {
        if nested && is_tok(items, j, &Token::Semicolon) {
            return (None, j + 1);
        }
        if is_brace_block(items, j) {
            return (
                Some(Node::QualifiedRule {
                    prelude: (i as u32, j as u32),
                    block: j as u32,
                }),
                next_sibling(items, j),
            );
        }
        j = next_sibling(items, j);
    }
    (None, end)
}

/// Consume a declaration from the sibling range `i..end` (`items[i]` is the name ident).
/// `nested` rejects values that contain a top-level `{}` block (Syntax 2023, not for custom
/// properties).
pub(crate) fn consume_declaration(
    items: &[Item],
    i: usize,
    end: usize,
    nested: bool,
) -> Option<Node> {
    let name = match items.get(i) {
        Some(Item::Token(Token::Ident(n))) => n.clone(),
        _ => return None,
    };
    let j = skip_ws(items, i + 1, end);
    if !is_tok(items, j, &Token::Colon) {
        return None;
    }
    let vstart = j + 1;
    let mut vend = end;
    // `!important`: the last two non-whitespace siblings are `!` and `important`.
    let sibs: Vec<usize> = siblings(items, vstart, end)
        .filter(|&k| !items.get(k).is_some_and(Item::is_ws))
        .collect();
    let mut important = false;
    if let [.., bang, imp] = sibs.as_slice() {
        let is_bang = matches!(items.get(*bang), Some(Item::Token(Token::Delim('!'))));
        let is_imp = matches!(items.get(*imp), Some(Item::Token(Token::Ident(s))) if s.eq_ignore_ascii_case("important"));
        if is_bang && is_imp {
            important = true;
            vend = *bang;
        }
    }
    if nested
        && !name.starts_with("--")
        && siblings(items, vstart, vend).any(|k| is_brace_block(items, k))
    {
        return None;
    }
    Some(Node::Declaration {
        name,
        value: (vstart as u32, vend as u32),
        important,
    })
}

/// Index of the next top-level `;` in `i..end` (or `end`).
fn find_semicolon(items: &[Item], i: usize, end: usize) -> usize {
    siblings(items, i, end)
        .find(|&k| is_tok(items, k, &Token::Semicolon))
        .unwrap_or(end)
}

/// "Consume a list of rules" over a sibling range.
pub(crate) fn rule_list(items: &[Item], start: usize, end: usize, top_level: bool) -> Vec<Node> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        match items.get(i) {
            Some(Item::Token(Token::Whitespace)) => i += 1,
            Some(Item::Token(Token::Cdo | Token::Cdc)) if top_level => i += 1,
            Some(Item::Token(Token::AtKeyword(_))) => {
                let (n, next) = consume_at_rule(items, i, end);
                out.push(n);
                i = next;
            }
            _ => {
                let (n, next) = consume_qualified_rule(items, i, end, false);
                out.push(n.unwrap_or(Node::Error(SyntaxError::Invalid)));
                i = next;
            }
        }
    }
    out
}

/// "Consume a list of declarations" (2021 draft) over a sibling range.
pub(crate) fn declaration_list(items: &[Item], start: usize, end: usize) -> Vec<Node> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        match items.get(i) {
            Some(Item::Token(Token::Whitespace | Token::Semicolon)) => i += 1,
            Some(Item::Token(Token::AtKeyword(_))) => {
                let (n, next) = consume_at_rule(items, i, end);
                out.push(n);
                i = next;
            }
            Some(Item::Token(Token::Ident(_))) => {
                let stop = find_semicolon(items, i, end);
                out.push(
                    consume_declaration(items, i, stop, false)
                        .unwrap_or(Node::Error(SyntaxError::Invalid)),
                );
                i = stop;
            }
            _ => {
                out.push(Node::Error(SyntaxError::Invalid));
                i = find_semicolon(items, i, end);
            }
        }
    }
    out
}

/// "Consume a block's contents" (declarations, at-rules and nested qualified rules).
pub(crate) fn block_contents_list(items: &[Item], start: usize, end: usize) -> Vec<Node> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        match items.get(i) {
            Some(Item::Token(Token::Whitespace | Token::Semicolon)) => i += 1,
            Some(Item::Token(Token::AtKeyword(_))) => {
                let (n, next) = consume_at_rule(items, i, end);
                out.push(n);
                i = next;
            }
            other => {
                if matches!(other, Some(Item::Token(Token::Ident(_)))) {
                    let stop = find_semicolon(items, i, end);
                    if let Some(d) = consume_declaration(items, i, stop, true) {
                        out.push(d);
                        i = stop;
                        continue;
                    }
                }
                let (n, next) = consume_qualified_rule(items, i, end, true);
                out.push(n.unwrap_or(Node::Error(SyntaxError::Invalid)));
                i = next;
            }
        }
    }
    out
}

/// Parse a stylesheet (top level: CDO/CDC ignored). `unicode_range` selects the 2021
/// tokenizer behaviour.
pub fn parse_stylesheet_nodes(css: &str, unicode_range: bool) -> (Parsed<'_>, Vec<Node>) {
    let p = tree(css, unicode_range);
    let n = rule_list(&p.items, 0, p.items.len(), true);
    (p, n)
}

/// Parse a list of rules (CDO/CDC are not special).
pub fn parse_rule_list(css: &str, unicode_range: bool) -> (Parsed<'_>, Vec<Node>) {
    let p = tree(css, unicode_range);
    let n = rule_list(&p.items, 0, p.items.len(), false);
    (p, n)
}

/// Parse a list of declarations (2021 draft).
pub fn parse_declaration_list(css: &str, unicode_range: bool) -> (Parsed<'_>, Vec<Node>) {
    let p = tree(css, unicode_range);
    let n = declaration_list(&p.items, 0, p.items.len());
    (p, n)
}

/// Parse a block's contents.
pub fn parse_blocks_contents(css: &str, unicode_range: bool) -> (Parsed<'_>, Vec<Node>) {
    let p = tree(css, unicode_range);
    let n = block_contents_list(&p.items, 0, p.items.len());
    (p, n)
}

/// Parse one rule.
pub fn parse_one_rule(css: &str, unicode_range: bool) -> (Parsed<'_>, Node) {
    let p = tree(css, unicode_range);
    let items = &p.items;
    let end = items.len();
    let i = skip_ws(items, 0, end);
    let node = if i >= end {
        Node::Error(SyntaxError::Empty)
    } else {
        let (n, next) = if matches!(items.get(i), Some(Item::Token(Token::AtKeyword(_)))) {
            let (n, next) = consume_at_rule(items, i, end);
            (Some(n), next)
        } else {
            consume_qualified_rule(items, i, end, false)
        };
        match n {
            None => Node::Error(SyntaxError::Invalid),
            Some(n) => {
                if skip_ws(items, next, end) < end {
                    Node::Error(SyntaxError::ExtraInput)
                } else {
                    n
                }
            }
        }
    };
    (p, node)
}

/// Parse one declaration.
pub fn parse_one_declaration(css: &str, unicode_range: bool) -> (Parsed<'_>, Node) {
    let p = tree(css, unicode_range);
    let items = &p.items;
    let end = items.len();
    let i = skip_ws(items, 0, end);
    let node = if i >= end {
        Node::Error(SyntaxError::Empty)
    } else {
        consume_declaration(items, i, end, false).unwrap_or(Node::Error(SyntaxError::Invalid))
    };
    (p, node)
}

/// Parse one component value: returns the index of the item, or an error.
pub fn parse_one_component_value(
    css: &str,
    unicode_range: bool,
) -> (Parsed<'_>, Result<usize, SyntaxError>) {
    let p = tree(css, unicode_range);
    let items = &p.items;
    let end = items.len();
    let i = skip_ws(items, 0, end);
    let r = if i >= end {
        Err(SyntaxError::Empty)
    } else {
        let next = next_sibling(items, i);
        if skip_ws(items, next, end) < end {
            Err(SyntaxError::ExtraInput)
        } else {
            Ok(i)
        }
    };
    (p, r)
}

/// Parse a list of component values: all top-level items.
pub fn parse_component_value_list(css: &str, unicode_range: bool) -> Parsed<'_> {
    tree(css, unicode_range)
}

/// Parse a list of component values into a flat tree (preprocessing included), as used for
/// `style=""` attributes and custom property values. Bounded by `max_items`.
pub(crate) fn tokenize_items(css: &str, max_items: usize, max_errors: usize) -> (Vec<Item>, bool) {
    let source = preprocess(css);
    let (items, _, truncated) = build_tree(&source, false, max_items, max_errors);
    (items, truncated)
}

/// The `<an+b>` microsyntax (Syntax §6) over the sibling range `start..end`. Values saturate
/// at the `i32` range.
pub fn parse_anb(items: &[Item], start: usize, end: usize) -> Option<(i32, i32)> {
    let sibs: Vec<usize> = siblings(items, start, end)
        .filter(|&k| !items.get(k).is_some_and(Item::is_ws))
        .collect();
    // Whitespace matters in two places: between `+` and `n`, and inside "3 n".
    let tok = |k: usize| items.get(k).and_then(Item::token);
    let adjacent = |a: usize, b: usize| b == a + 1;
    let first = *sibs.first()?;
    let int_of = |t: &Token| -> Option<(i32, bool)> {
        match t {
            Token::Number(n) => n.int_value().map(|v| (v, n.signed)),
            _ => None,
        }
    };
    // Parse "n…" forms given the A value and the text after the leading `n` (lowercased).
    // Returns (A, B, consumed_extra) where rest tokens after are handled by the caller.
    enum Tail {
        None,
        Signed,   // expects <signed-integer> or ['+'|'-'] <signless-integer>
        Signless, // expects <signless-integer>, negated (from "n-")
    }
    fn parse_n_suffix(rest: &str) -> Option<(Option<i32>, Tail)> {
        // rest is what follows the leading 'n' (already lowercased)
        if rest.is_empty() {
            return Some((None, Tail::Signed));
        }
        if rest == "-" {
            return Some((None, Tail::Signless));
        }
        let digits = rest.strip_prefix('-')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let v: i64 = digits.parse().unwrap_or(i64::MAX);
        Some((
            Some((-v).clamp(i32::MIN as i64, i32::MAX as i64) as i32),
            Tail::None,
        ))
    }
    let finish = |a: i32, tail: Tail, rest: &[usize]| -> Option<(i32, i32)> {
        match tail {
            Tail::None => rest.is_empty().then_some((a, 0)),
            Tail::Signed => match rest {
                [] => Some((a, 0)),
                [k] => match tok(*k)? {
                    Token::Number(n) if n.signed => n.int_value().map(|b| (a, b)),
                    _ => None,
                },
                [s, k] => {
                    let sign = match tok(*s)? {
                        Token::Delim('+') => 1i64,
                        Token::Delim('-') => -1i64,
                        _ => return None,
                    };
                    match tok(*k)? {
                        Token::Number(n) if !n.signed => n.int_value().map(|b| {
                            (
                                a,
                                (sign * b as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                            )
                        }),
                        _ => None,
                    }
                }
                _ => None,
            },
            Tail::Signless => match rest {
                [k] => match tok(*k)? {
                    Token::Number(n) if !n.signed => n
                        .int_value()
                        .map(|b| (a, (-(b as i64)).max(i32::MIN as i64) as i32)),
                    _ => None,
                },
                _ => None,
            },
        }
    };
    match tok(first)? {
        Token::Ident(s) => {
            let lower = s.to_ascii_lowercase();
            if sibs.len() == 1 && lower == "odd" {
                return Some((2, 1));
            }
            if sibs.len() == 1 && lower == "even" {
                return Some((2, 0));
            }
            let (a, rest) = match lower.strip_prefix("-n") {
                Some(r) => (-1, r),
                None => (1, lower.strip_prefix('n')?),
            };
            let (b, tail) = parse_n_suffix(rest)?;
            match b {
                Some(b) => sibs[1..].is_empty().then_some((a, b)),
                None => finish(a, tail, &sibs[1..]),
            }
        }
        Token::Delim('+') => {
            let second = *sibs.get(1)?;
            if !adjacent(first, second) {
                return None;
            }
            let Token::Ident(s) = tok(second)? else {
                return None;
            };
            let lower = s.to_ascii_lowercase();
            let rest = lower.strip_prefix('n')?;
            let (b, tail) = parse_n_suffix(rest)?;
            match b {
                Some(b) => sibs[2..].is_empty().then_some((1, b)),
                None => finish(1, tail, &sibs[2..]),
            }
        }
        Token::Number(_) => {
            let (v, _) = int_of(tok(first)?)?;
            (sibs.len() == 1).then_some((0, v))
        }
        Token::Dimension(n, unit) => {
            let a = n.int_value()?;
            let lower = unit.to_ascii_lowercase();
            let rest = lower.strip_prefix('n')?;
            let (b, tail) = parse_n_suffix(rest)?;
            match b {
                Some(b) => sibs[1..].is_empty().then_some((a, b)),
                None => finish(a, tail, &sibs[1..]),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_tree_closes_blocks() {
        let p = parse_component_value_list("a(b[c]{d)e}", false);
        // a( b [ c ] { d ) e } : `)` inside `{}` is an ordinary token; EOF closes `a(`.
        assert_eq!(p.items.len(), 8);
        assert!(matches!(p.items[0], Item::Block { end: 8, .. }));
        assert!(matches!(p.items[2], Item::Block { end: 4, .. }));
        assert!(matches!(p.items[4], Item::Block { end: 8, .. }));
        assert!(matches!(p.items[6], Item::Token(Token::RParen)));
    }

    #[test]
    fn deep_nesting_is_flat() {
        let css = "(".repeat(200_000);
        let p = parse_component_value_list(&css, false);
        assert_eq!(p.items.len(), 200_000);
        drop(p);
    }

    #[test]
    fn anb_basics() {
        let p = parse_component_value_list("2n+1", false);
        assert_eq!(parse_anb(&p.items, 0, p.items.len()), Some((2, 1)));
        let p = parse_component_value_list("-n- 3", false);
        assert_eq!(parse_anb(&p.items, 0, p.items.len()), Some((-1, -3)));
    }
}
