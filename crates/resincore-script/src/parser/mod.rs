//! Recursive-descent parser with an explicit nesting bound.
//!
//! Every recursive cycle of the grammar passes through a function that calls
//! [`Parser::enter`], so the call depth is at most a small constant times
//! [`ParseLimits::max_nesting`]. Binary operators use an operator stack, prefix operators a
//! loop, member/call chains and `else if` chains loops, so long flat chains cost no nesting.
//! Post-passes over the tree (pattern reinterpretation, bound names) use explicit work lists.

mod expr;
mod func;
mod pattern;
mod scope;
mod stmt;

use crate::ast::{Ast, Name, NodeId, NodeKind, Span};
use crate::lexer::{F_ESCAPED, F_OCTAL, Lexer, Tok, Token};
use crate::{ErrorKind, ParseLimits, SyntaxError};

/// Errors are boxed so that `Result`s on the recursive path stay pointer-sized.
pub(crate) type PResult<T> = Result<T, Box<SyntaxError>>;

/// Indices of the names every interner has (`crate::ast::KEYWORDS`), so the parser
/// compares integers.
#[allow(dead_code)]
pub(crate) mod kw {
    use crate::ast::Name;
    pub const BREAK: Name = Name(0);
    pub const CASE: Name = Name(1);
    pub const CATCH: Name = Name(2);
    pub const CLASS: Name = Name(3);
    pub const CONST: Name = Name(4);
    pub const CONTINUE: Name = Name(5);
    pub const DEBUGGER: Name = Name(6);
    pub const DEFAULT: Name = Name(7);
    pub const DELETE: Name = Name(8);
    pub const DO: Name = Name(9);
    pub const ELSE: Name = Name(10);
    pub const ENUM: Name = Name(11);
    pub const EXPORT: Name = Name(12);
    pub const EXTENDS: Name = Name(13);
    pub const FALSE: Name = Name(14);
    pub const FINALLY: Name = Name(15);
    pub const FOR: Name = Name(16);
    pub const FUNCTION: Name = Name(17);
    pub const IF: Name = Name(18);
    pub const IMPORT: Name = Name(19);
    pub const IN: Name = Name(20);
    pub const INSTANCEOF: Name = Name(21);
    pub const NEW: Name = Name(22);
    pub const NULL: Name = Name(23);
    pub const RETURN: Name = Name(24);
    pub const SUPER: Name = Name(25);
    pub const SWITCH: Name = Name(26);
    pub const THIS: Name = Name(27);
    pub const THROW: Name = Name(28);
    pub const TRUE: Name = Name(29);
    pub const TRY: Name = Name(30);
    pub const TYPEOF: Name = Name(31);
    pub const VAR: Name = Name(32);
    pub const VOID: Name = Name(33);
    pub const WHILE: Name = Name(34);
    pub const WITH: Name = Name(35);
    pub const YIELD: Name = Name(36);
    pub const AWAIT: Name = Name(37);
    pub const LET: Name = Name(38);
    pub const STATIC: Name = Name(39);
    pub const ASYNC: Name = Name(46);
    pub const OF: Name = Name(47);
    pub const GET: Name = Name(48);
    pub const SET: Name = Name(49);
    pub const TARGET: Name = Name(50);
    pub const META: Name = Name(51);
    pub const AS: Name = Name(52);
    pub const FROM: Name = Name(53);
    pub const EVAL: Name = Name(54);
    pub const ARGUMENTS: Name = Name(55);
    pub const CONSTRUCTOR: Name = Name(56);
    pub const PROTOTYPE: Name = Name(57);
    pub const PROTO: Name = Name(58);
}

fn is_reserved_always(n: Name) -> bool {
    n.0 <= kw::WITH.0
}

fn is_strict_reserved(n: Name) -> bool {
    n == kw::YIELD || (kw::LET.0..=45).contains(&n.0)
}

/// Parameters of the grammar and other per-function state.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ctx {
    strict: bool,
    in_function: bool,
    /// `[Yield]`: `yield` is an operator.
    yield_: bool,
    /// `[Await]`: `await` is an operator.
    await_: bool,
    /// Parsing the formal parameters of a generator (yield expressions are errors).
    gen_params: bool,
    /// Parsing the formal parameters of an async function (await expressions are errors).
    async_params: bool,
    new_target: bool,
    super_prop: bool,
    super_call: bool,
    /// Inside a class field initializer or static block (`arguments` is an error).
    no_arguments: bool,
    /// Inside a class static block (`await` is reserved, `return` is an error).
    static_block: bool,
    /// Direct eval code: private names may refer to the calling code's classes.
    eval_private: bool,
}

/// The private names of one class body (`AllPrivateNamesValid`).
#[derive(Default)]
pub(crate) struct PrivScope {
    /// Name â†’ kinds declared (`PRIV_*` bits).
    declared: std::collections::HashMap<Name, u8>,
    /// References not yet checked.
    refs: Vec<(Name, u32)>,
}

pub(crate) const PRIV_GET: u8 = 1;
pub(crate) const PRIV_SET: u8 = 2;
pub(crate) const PRIV_OTHER: u8 = 4;
pub(crate) const PRIV_STATIC: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LabelKind {
    Loop,
    Switch,
    Other,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Label {
    name: Option<Name>,
    kind: LabelKind,
    stmt_start: u32,
}

pub(crate) struct Parser<'s> {
    lx: Lexer<'s>,
    src: &'s str,
    tok: Token,
    peeked: Option<Token>,
    prev_end: u32,
    ast: Ast,
    scratch: Vec<NodeId>,
    ctx: Ctx,
    depth: u32,
    max_depth: u32,
    module: bool,
    labels: Vec<Label>,
    scopes: Vec<scope::Scope>,
    scope_pool: Vec<scope::Scope>,
    /// A cover-grammar-only construct (`{a = 1}`, duplicate `__proto__`) that is an error
    /// unless the enclosing literal becomes a destructuring pattern.
    pending_cover: Option<(u32, &'static str)>,
    /// First `yield` / `await` expression and `await` identifier since the last function or
    /// cover boundary (arrow parameter checks).
    yield_pos: Option<u32>,
    await_pos: Option<u32>,
    await_ident_pos: Option<u32>,
    /// `[~In]`: `in` is not a binary operator (for-statement heads).
    no_in: bool,
    exported: std::collections::HashSet<Name>,
    export_locals: Vec<(Name, u32)>,
    bin_stack: Vec<(NodeId, expr::BinOp, u8, u32)>,
    unary_stack: Vec<(expr::Prefix, u32)>,
    privates: Vec<PrivScope>,
    /// Re-parse: functions whose bodies to skip, and the start of the function re-parsed.
    skip: &'s [SkipFn],
    skip_root: u32,
}

/// Parse direct-eval code: strictness and `new.target`/`super` come from the calling code.
pub(crate) fn parse_eval(
    src: &str,
    limits: &ParseLimits,
    strict: bool,
    new_target: bool,
    super_prop: bool,
    super_call: bool,
    no_arguments: bool,
) -> Result<Ast, SyntaxError> {
    let ctx = Ctx {
        strict,
        new_target,
        super_prop,
        super_call,
        no_arguments,
        eval_private: true,
        ..Ctx::default()
    };
    parse_with(src, limits, false, ctx)
}

/// Where [`parse_function_at`] starts parsing a function again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FnSyntax {
    /// `function` / `async function` (expression or declaration), at the node's start.
    Plain,
    /// A method, getter, setter or class constructor, at the `(` of its parameters.
    Method { paren: u32 },
    /// An arrow function, at the node's start.
    Arrow,
    /// A class field initializer, at its `=`.
    Field,
    /// A class static block, at `static`.
    StaticBlock,
}

/// A function of an already-parsed source whose body a re-parse skips: the body ends at
/// byte `end` and the node gets `flags`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SkipFn {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) flags: u16,
}

/// Parse the one function of already-checked source `src` that starts at byte `start`
/// (lazy compilation). The context is permissive (strictness comes from `flags`; `super`,
/// `new.target` and any private name are allowed): every early error was reported when the
/// whole source was parsed. Spans are offsets into `src`. The bodies of nested functions
/// listed in `skip` (sorted by start) are not parsed: their nodes have parameters, an
/// empty body and the listed flags.
pub(crate) fn parse_function_at(
    src: &str,
    limits: &ParseLimits,
    module: bool,
    start: u32,
    flags: u16,
    syntax: FnSyntax,
    skip: &[SkipFn],
) -> Result<(Ast, NodeId), SyntaxError> {
    let ctx = Ctx {
        strict: flags & crate::ast::FnFlags::STRICT != 0,
        new_target: true,
        super_prop: true,
        super_call: true,
        eval_private: true,
        ..Ctx::default()
    };
    let at = match syntax {
        FnSyntax::Method { paren } => paren,
        _ => start,
    };
    if at as usize >= src.len() {
        return Err(SyntaxError::new(src, ErrorKind::Syntax, "bad function", at));
    }
    let mut p = new_parser(src, limits, module, ctx);
    p.skip = skip;
    p.skip_root = start;
    p.lx.reset(at as usize);
    let f = p
        .next()
        .and_then(|()| p.reparse_function(start, flags, syntax))
        .map_err(|e| *e)?;
    p.ast.names = std::mem::take(&mut p.lx.names);
    p.ast.strings = std::mem::take(&mut p.lx.strings);
    Ok((p.ast, f))
}

pub(crate) fn parse(src: &str, limits: &ParseLimits, module: bool) -> Result<Ast, SyntaxError> {
    let ctx = Ctx {
        strict: module,
        ..Ctx::default()
    };
    parse_with(src, limits, module, ctx)
}

fn parse_with(src: &str, limits: &ParseLimits, module: bool, ctx: Ctx) -> Result<Ast, SyntaxError> {
    if src.len() > limits.max_source_len {
        return Err(SyntaxError::new(
            src,
            ErrorKind::SourceTooLong,
            "source too long",
            0,
        ));
    }
    if u32::try_from(src.len()).is_err() {
        return Err(SyntaxError::new(
            src,
            ErrorKind::SourceTooLong,
            "source too long",
            0,
        ));
    }
    let mut p = new_parser(src, limits, module, ctx);
    p.next().and_then(|()| p.parse_program()).map_err(|e| *e)?;
    p.ast.names = std::mem::take(&mut p.lx.names);
    p.ast.strings = std::mem::take(&mut p.lx.strings);
    Ok(p.ast)
}

fn new_parser<'s>(src: &'s str, limits: &ParseLimits, module: bool, ctx: Ctx) -> Parser<'s> {
    let lx = Lexer::new(src, limits, module);
    let dummy = Token {
        kind: Tok::Eof,
        start: 0,
        end: 0,
        newline_before: false,
        flags: 0,
        value: 0,
        aux: 0,
        num: 0.0,
    };
    Parser {
        lx,
        src,
        tok: dummy,
        peeked: None,
        prev_end: 0,
        ast: Ast::new(module),
        scratch: Vec::new(),
        ctx,
        depth: 0,
        max_depth: limits.max_nesting,
        module,
        labels: Vec::new(),
        scopes: Vec::new(),
        scope_pool: Vec::new(),
        pending_cover: None,
        yield_pos: None,
        await_pos: None,
        await_ident_pos: None,
        no_in: false,
        exported: Default::default(),
        export_locals: Vec::new(),
        bin_stack: Vec::new(),
        unary_stack: Vec::new(),
        privates: Vec::new(),
        skip: &[],
        skip_root: u32::MAX,
    }
}

impl<'s> Parser<'s> {
    /// The body of the function starting at `start` is to be skipped (re-parse).
    fn skipped(&self, start: u32) -> Option<SkipFn> {
        if self.skip.is_empty() || start == self.skip_root {
            return None;
        }
        let i = self.skip.binary_search_by_key(&start, |s| s.start).ok()?;
        self.skip.get(i).copied()
    }

    /// Continue after a skipped function body ending at `end`.
    fn skip_to(&mut self, end: u32) -> PResult<()> {
        if end as usize > self.src.len() || end < self.tok.start {
            return self.err("bad function", self.tok.start);
        }
        self.peeked = None;
        self.lx.reset(end as usize);
        self.next()?;
        self.prev_end = end;
        Ok(())
    }

    // ----- tokens -----

    fn next(&mut self) -> PResult<()> {
        self.prev_end = self.tok.end;
        self.tok = match self.peeked.take() {
            Some(t) => t,
            None => self.lx.next_token()?,
        };
        Ok(())
    }

    fn peek(&mut self) -> PResult<Token> {
        if let Some(t) = self.peeked {
            return Ok(t);
        }
        let t = self.lx.next_token()?;
        self.peeked = Some(t);
        Ok(t)
    }

    /// The token after the peeked one (the lexer is rewound afterwards).
    fn peek2(&mut self) -> PResult<Token> {
        self.peek()?;
        let save = self.lx.pos();
        let t = self.lx.next_token();
        self.lx.reset(save);
        Ok(t?)
    }

    fn rescan_regex(&mut self) -> PResult<()> {
        self.peeked = None;
        let t = self.tok;
        self.tok = self.lx.rescan_regex(&t)?;
        Ok(())
    }

    fn rescan_template(&mut self) -> PResult<()> {
        self.peeked = None;
        let t = self.tok;
        self.tok = self.lx.rescan_template(&t)?;
        Ok(())
    }

    fn at(&self, k: Tok) -> bool {
        self.tok.kind == k
    }

    fn eat(&mut self, k: Tok) -> PResult<bool> {
        if self.tok.kind == k {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect(&mut self, k: Tok) -> PResult<()> {
        if self.tok.kind == k {
            self.next()
        } else {
            self.unexpected()
        }
    }

    /// The current token is the unescaped keyword or contextual word `name`.
    fn is_kw(&self, name: Name) -> bool {
        self.tok.kind == Tok::Ident && self.tok.value == name.0 && !self.tok.has(F_ESCAPED)
    }

    fn tok_is_kw(t: &Token, name: Name) -> bool {
        t.kind == Tok::Ident && t.value == name.0 && !t.has(F_ESCAPED)
    }

    fn eat_kw(&mut self, name: Name) -> PResult<bool> {
        if self.is_kw(name) {
            self.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect_kw(&mut self, name: Name) -> PResult<()> {
        if self.is_kw(name) {
            self.next()
        } else {
            self.unexpected()
        }
    }

    /// Automatic semicolon insertion (ECMA-262 §12.10).
    fn semicolon(&mut self) -> PResult<()> {
        if self.eat(Tok::Semi)? {
            return Ok(());
        }
        if self.at(Tok::RBrace) || self.at(Tok::Eof) || self.tok.newline_before {
            return Ok(());
        }
        self.unexpected()
    }

    /// The current token cannot be followed without a line break (ASI possible here).
    fn can_insert_semicolon(&self) -> bool {
        self.at(Tok::Semi) || self.at(Tok::RBrace) || self.at(Tok::Eof) || self.tok.newline_before
    }

    // ----- errors -----

    fn err<T>(&self, msg: &'static str, at: u32) -> PResult<T> {
        Err(Box::new(SyntaxError::new(
            self.src,
            ErrorKind::Syntax,
            msg,
            at,
        )))
    }

    fn unexpected<T>(&self) -> PResult<T> {
        let msg = match self.tok.kind {
            Tok::Eof => "unexpected end of input",
            _ => "unexpected token",
        };
        self.err(msg, self.tok.start)
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Box::new(SyntaxError::new(
                self.src,
                ErrorKind::NestingTooDeep,
                "nesting too deep",
                self.tok.start,
            )));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ----- nodes -----

    fn span(&self, start: u32) -> Span {
        Span {
            start,
            end: self.prev_end.max(start),
        }
    }

    fn node(&mut self, kind: NodeKind, start: u32) -> NodeId {
        let span = self.span(start);
        self.ast.push(kind, span)
    }

    fn kind(&self, id: NodeId) -> NodeKind {
        self.ast.node(id).kind
    }

    fn list_from(&mut self, mark: usize) -> crate::ast::ListId {
        let l = self.ast.push_list(self.scratch.get(mark..).unwrap_or(&[]));
        self.scratch.truncate(mark);
        l
    }

    // ----- identifiers -----

    /// Early errors of `IdentifierReference`, `LabelIdentifier` and the shared part of
    /// `BindingIdentifier`.
    fn check_ident_ref(&mut self, name: Name, at: u32) -> PResult<()> {
        if is_reserved_always(name) {
            return self.err("unexpected reserved word", at);
        }
        if self.ctx.strict && is_strict_reserved(name) {
            return self.err("unexpected strict mode reserved word", at);
        }
        if name == kw::YIELD && (self.ctx.yield_ || self.ctx.gen_params) {
            return self.err("yield is reserved in generators", at);
        }
        if name == kw::ARGUMENTS && self.ctx.no_arguments {
            return self.err(
                "arguments is not allowed in class field initializer or static initialization block",
                at,
            );
        }
        if name == kw::AWAIT {
            if self.ctx.await_ || self.ctx.async_params || self.module || self.ctx.static_block {
                return self.err("await is reserved here", at);
            }
            self.await_ident_pos.get_or_insert(at);
        }
        Ok(())
    }

    /// Early errors of `LabelIdentifier` (`arguments` is a valid label everywhere).
    fn check_label(&mut self, name: Name, at: u32) -> PResult<()> {
        let saved = self.ctx.no_arguments;
        self.ctx.no_arguments = false;
        let r = self.check_ident_ref(name, at);
        self.ctx.no_arguments = saved;
        r
    }

    /// Early errors of `BindingIdentifier`.
    fn check_binding(&mut self, name: Name, at: u32) -> PResult<()> {
        self.check_ident_ref(name, at)?;
        if self.ctx.strict && (name == kw::EVAL || name == kw::ARGUMENTS) {
            return self.err("invalid binding name in strict mode", at);
        }
        Ok(())
    }

    /// Re-check a binding name after the code became strict (`"use strict"` in a body).
    fn check_binding_strict(&self, name: Name, at: u32) -> PResult<()> {
        if is_strict_reserved(name) || name == kw::EVAL || name == kw::ARGUMENTS {
            return self.err("invalid binding name in strict mode", at);
        }
        Ok(())
    }

    /// Record a use of the private name `name`; checked when its class body ends.
    fn note_private_ref(&mut self, name: Name, at: u32) -> PResult<()> {
        match self.privates.last_mut() {
            Some(p) => {
                p.refs.push((name, at));
                Ok(())
            }
            None if self.ctx.eval_private => {
                if !self.ast.outer_privates.contains(&name) && self.ast.outer_privates.len() < 4096
                {
                    self.ast.outer_privates.push(name);
                }
                Ok(())
            }
            None => self.err("reference to an undeclared private name", at),
        }
    }

    /// Declare a private class element; `kind` is `PRIV_*` bits.
    fn declare_private(&mut self, name: Name, kind: u8, at: u32) -> PResult<()> {
        if self.lx.names.get(name) == "#constructor" {
            return self.err("#constructor is not a valid private name", at);
        }
        let Some(p) = self.privates.last_mut() else {
            return Ok(());
        };
        match p.declared.get(&name).copied() {
            None => {
                p.declared.insert(name, kind);
                Ok(())
            }
            Some(old) => {
                let accessors = (old | kind) & PRIV_OTHER == 0
                    && old & kind & (PRIV_GET | PRIV_SET) == 0
                    && (old & PRIV_STATIC) == (kind & PRIV_STATIC);
                if accessors {
                    p.declared.insert(name, old | kind);
                    Ok(())
                } else {
                    self.err("duplicate private name", at)
                }
            }
        }
    }

    /// End of a class body: unresolved private references move to the enclosing class, or
    /// are errors at the outermost class.
    fn close_private_scope(&mut self) -> PResult<()> {
        let Some(p) = self.privates.pop() else {
            return Ok(());
        };
        for (name, at) in p.refs {
            if !p.declared.contains_key(&name) {
                self.note_private_ref(name, at)?;
            }
        }
        Ok(())
    }

    fn parse_ident_ref(&mut self) -> PResult<NodeId> {
        if !self.at(Tok::Ident) {
            return self.unexpected();
        }
        let t = self.tok;
        self.check_ident_ref(t.name(), t.start)?;
        self.next()?;
        Ok(self.node(NodeKind::Identifier { name: t.name() }, t.start))
    }

    fn parse_binding_ident(&mut self) -> PResult<NodeId> {
        if !self.at(Tok::Ident) {
            return self.unexpected();
        }
        let t = self.tok;
        self.check_binding(t.name(), t.start)?;
        self.next()?;
        Ok(self.node(NodeKind::Identifier { name: t.name() }, t.start))
    }

    /// Any `IdentifierName` (property names after `.`, import/export names).
    fn parse_ident_name(&mut self) -> PResult<Name> {
        if !self.at(Tok::Ident) {
            return self.unexpected();
        }
        let n = self.tok.name();
        self.next()?;
        Ok(n)
    }

    /// Strict-mode checks of literal tokens, done when the token is consumed.
    fn check_literal(&self, t: &Token) -> PResult<()> {
        if self.ctx.strict && t.has(F_OCTAL) {
            return self.err(
                match t.kind {
                    Tok::Number => "legacy octal literal in strict mode",
                    _ => "octal escape sequence in strict mode",
                },
                t.start,
            );
        }
        Ok(())
    }

    // ----- program -----

    fn parse_program(&mut self) -> PResult<()> {
        self.enter_scope(scope::TOP);
        let mark = self.scratch.len();
        self.parse_directives(mark, true)?;
        while !self.at(Tok::Eof) {
            let s = if self.module {
                self.parse_module_item()?
            } else {
                self.parse_statement_list_item()?
            };
            self.scratch.push(s);
        }
        if self.module {
            self.check_exports()?;
        }
        self.exit_scope();
        self.ast.strict = self.ctx.strict;
        let body = self.list_from(mark);
        let root = self.ast.push(
            NodeKind::Program { body },
            Span {
                start: 0,
                end: self.src.len() as u32,
            },
        );
        self.ast.root = Some(root);
        Ok(())
    }

    /// Parse the directive prologue of a script or function body into the scratch list.
    /// Returns whether a `"use strict"` directive made the code strict.
    fn parse_directives(&mut self, _mark: usize, simple_params: bool) -> PResult<bool> {
        let mut octal_at: Option<u32> = None;
        let mut became = false;
        while self.at(Tok::String) {
            let t = self.tok;
            let stmt = self.parse_statement_list_item()?;
            self.scratch.push(stmt);
            let is_directive = match self.kind(stmt) {
                NodeKind::ExpressionStatement { expr, .. } => {
                    let e = self.ast.node(expr);
                    matches!(e.kind, NodeKind::String(_))
                        && !e.parenthesized
                        && e.span.start == t.start
                        && e.span.end == t.end
                }
                _ => false,
            };
            if !is_directive {
                break;
            }
            if let NodeKind::ExpressionStatement { directive, .. } = self.ast.kind_mut(stmt) {
                *directive = true;
            }
            let raw = self
                .src
                .get(t.start as usize + 1..(t.end as usize).saturating_sub(1))
                .unwrap_or("");
            if raw == "use strict" {
                if !simple_params {
                    return self.err(
                        "\"use strict\" not allowed in function with non-simple parameters",
                        t.start,
                    );
                }
                if let Some(at) = octal_at {
                    return self.err("octal escape sequence in strict mode", at);
                }
                if !self.ctx.strict {
                    self.ctx.strict = true;
                    became = true;
                }
            } else if t.has(F_OCTAL) && octal_at.is_none() {
                octal_at = Some(t.start);
            }
        }
        Ok(became)
    }
}
