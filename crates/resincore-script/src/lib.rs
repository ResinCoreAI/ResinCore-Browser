//! ResinCoreScript: the ES2020 lexer and parser (phase-2 design §10) and the engine in
//! [`vm`] (phase-4 design).
//!
//! [`parse_script`] and [`parse_module`] turn source text into an [`Ast`] (an arena of
//! nodes addressed by index, ADR 0010) or a [`SyntaxError`]. The parser:
//!
//! - accepts ECMAScript 2020 (ES2020) in sloppy and strict mode, including ASI, regular
//!   expression literals (kept as source + validated flags, never compiled), template literals
//!   (tagged and untagged), classes (methods, accessors, `static`; no fields — those are
//!   ES2022), async functions, generators, async generators, destructuring, spread/rest,
//!   optional chaining, `??`, BigInt literals, dynamic `import()`, `import.meta` and
//!   `import`/`export`;
//! - reports the early errors of ECMA-262 that do not need a RegExp pattern parser
//!   (see `docs/design/phase-2.md` §10 and the crate's test262 expectations);
//! - never panics on input, never recurses deeper than [`ParseLimits::max_nesting`] levels of
//!   syntactic nesting, and bounds the source length and token count.
//!
//! Annex B syntax is accepted in scripts: HTML-like comments, legacy octal literals and escapes
//! (sloppy mode), function declarations in `if` statements and labelled positions (sloppy
//! mode), duplicate block-level functions in sloppy mode, `for (var x = 1 in o)`, and calls
//! as assignment targets in sloppy mode (a runtime error, not an early error).
//!
//! Out of scope, rejected as syntax errors: everything newer than ES2020 (class fields,
//! private names and static blocks, logical assignment, numeric separators, top-level
//! `await`, hashbang comments, import attributes). RegExp pattern syntax is not checked here;
//! the RegExp engine (ROADMAP M4.2) validates patterns.

pub mod ast;
pub mod lexer;
mod parser;
pub mod regexp;
mod unicode;
#[rustfmt::skip]
mod unicode_tables;
pub mod vm;

use std::borrow::Cow;
use std::fmt;

pub use ast::{Ast, ListId, Name, Node, NodeId, NodeKind, Span, StrId};

/// Resource limits for one parse (phase-2 design §13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLimits {
    /// Longest accepted source text in bytes (default 64 MiB).
    pub max_source_len: usize,
    /// Deepest syntactic nesting (default 256). Statements, nested expressions (parentheses,
    /// array and object literals, template substitutions, arguments, assignment and
    /// conditional operands, `new`), function and arrow bodies, classes and binding patterns
    /// each count at least one level. Flat chains are parsed iteratively and do not count:
    /// binary operators, unary prefixes, member and call chains, comma lists and `else if`.
    /// The deepest accepted input parses on a 1 MiB stack, in debug builds too.
    pub max_nesting: u32,
    /// Most tokens the lexer produces (default 10,000,000). The node count is bounded by a
    /// small multiple of this.
    pub max_tokens: u32,
}

impl Default for ParseLimits {
    fn default() -> Self {
        ParseLimits {
            max_source_len: 64 * 1024 * 1024,
            max_nesting: 256,
            max_tokens: 10_000_000,
        }
    }
}

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The source is not valid ES2020 (including early errors).
    Syntax,
    /// The source is longer than [`ParseLimits::max_source_len`].
    SourceTooLong,
    /// Nesting is deeper than [`ParseLimits::max_nesting`].
    NestingTooDeep,
    /// More than [`ParseLimits::max_tokens`] tokens.
    TooManyTokens,
}

/// A parse failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// Category.
    pub kind: ErrorKind,
    /// Human-readable description.
    pub message: Cow<'static, str>,
    /// Byte offset in the source.
    pub offset: u32,
    /// 1-based line (line terminators: LF, CR, CRLF, U+2028, U+2029).
    pub line: u32,
    /// 1-based column in UTF-16 code units.
    pub column: u32,
}

impl SyntaxError {
    pub(crate) fn new(
        src: &str,
        kind: ErrorKind,
        message: impl Into<Cow<'static, str>>,
        offset: u32,
    ) -> SyntaxError {
        let (line, column) = line_column(src, offset as usize);
        SyntaxError {
            kind,
            message: message.into(),
            offset,
            line,
            column,
        }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for SyntaxError {}

fn line_column(src: &str, offset: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut col = 1u32;
    let mut prev_cr = false;
    for (i, c) in src.char_indices() {
        if i >= offset {
            break;
        }
        match c {
            '\n' if prev_cr => {}
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                line = line.saturating_add(1);
                col = 1;
            }
            _ => col = col.saturating_add(c.len_utf16() as u32),
        }
        prev_cr = c == '\r';
    }
    (line, col)
}

/// Parse `src` as a Script (sloppy unless it starts with a `"use strict"` directive).
pub fn parse_script(src: &str, limits: &ParseLimits) -> Result<Ast, SyntaxError> {
    parser::parse(src, limits, false)
}

/// Parse `src` as a Module (always strict; `import`/`export` allowed; HTML-like comments not).
pub fn parse_module(src: &str, limits: &ParseLimits) -> Result<Ast, SyntaxError> {
    parser::parse(src, limits, true)
}
