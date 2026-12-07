//! Statements, declarations and module items (ECMA-262 §14, §16.2).

use super::scope::{self, Bind};
use super::{Label, LabelKind, PResult, Parser, kw};
use crate::ast::{DeclKind, ListId, Name, NodeId, NodeKind, StrId};
use crate::lexer::{F_ESCAPED, Tok};

/// Where a statement appears (which declarations it may be).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Pos {
    /// `StatementListItem`: any declaration.
    List,
    /// Body of `if`/loops/`with`: no declarations.
    Sub,
    /// `LabelledItem` reached from a statement list.
    LabelInList,
    /// `LabelledItem` reached from a sub-statement position.
    LabelInSub,
}

impl Parser<'_> {
    pub(super) fn parse_statement_list_item(&mut self) -> PResult<NodeId> {
        self.parse_statement(Pos::List)
    }

    fn parse_sub_statement(&mut self) -> PResult<NodeId> {
        self.parse_statement(Pos::Sub)
    }

    /// Is the current `let` the start of a lexical declaration?
    fn let_starts_declaration(&mut self, pos: Pos) -> PResult<bool> {
        if !self.is_kw(kw::LET) {
            return Ok(false);
        }
        let p = self.peek()?;
        Ok(match p.kind {
            Tok::LBracket => true,
            Tok::LBrace => pos == Pos::List,
            Tok::Ident => {
                pos == Pos::List
                    && !(Self::tok_is_kw(&p, kw::IN) || Self::tok_is_kw(&p, kw::INSTANCEOF))
            }
            _ => false,
        })
    }

    pub(super) fn parse_statement(&mut self, pos: Pos) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_statement_inner(pos);
        self.leave();
        r
    }

    fn parse_statement_inner(&mut self, pos: Pos) -> PResult<NodeId> {
        let start = self.tok.start;
        let list = pos == Pos::List;
        let kind = self.tok.kind;
        match kind {
            Tok::LBrace => return self.parse_block_statement(),
            Tok::Semi => {
                self.next()?;
                return Ok(self.node(NodeKind::Empty, start));
            }
            Tok::Ident if !self.tok.has(F_ESCAPED) => {
                let n = self.tok.name();
                match n {
                    _ if n == kw::VAR => {
                        self.next()?;
                        let d = self.parse_var_decl(DeclKind::Var, false, start)?;
                        self.semicolon()?;
                        return Ok(self.finish_span(d, start));
                    }
                    _ if n == kw::CONST => {
                        if !list {
                            return self.err("lexical declaration not allowed here", start);
                        }
                        self.next()?;
                        let d = self.parse_var_decl(DeclKind::Const, false, start)?;
                        self.semicolon()?;
                        return Ok(self.finish_span(d, start));
                    }
                    _ if n == kw::LET => {
                        if self.let_starts_declaration(pos)? {
                            if !list {
                                return self.err("lexical declaration not allowed here", start);
                            }
                            self.next()?;
                            let d = self.parse_var_decl(DeclKind::Let, false, start)?;
                            self.semicolon()?;
                            return Ok(self.finish_span(d, start));
                        }
                        if self.peek()?.kind == Tok::LBracket {
                            return self.err("unexpected let [ in statement position", start);
                        }
                    }
                    _ if n == kw::FUNCTION => {
                        return self.parse_function_statement(pos, start);
                    }
                    _ if n == kw::ASYNC => {
                        let p = self.peek()?;
                        if Self::tok_is_kw(&p, kw::FUNCTION) && !p.newline_before {
                            if !list {
                                return self
                                    .err("async function declaration not allowed here", start);
                            }
                            self.next()?;
                            return self.parse_function_decl(start, true, false);
                        }
                    }
                    _ if n == kw::CLASS => {
                        if !list {
                            return self.err("class declaration not allowed here", start);
                        }
                        return self.parse_class(start, true, false);
                    }
                    _ if n == kw::IF => return self.parse_if(),
                    _ if n == kw::FOR => return self.parse_for(),
                    _ if n == kw::WHILE => return self.parse_while(),
                    _ if n == kw::DO => return self.parse_do_while(),
                    _ if n == kw::CONTINUE || n == kw::BREAK => return self.parse_jump(),
                    _ if n == kw::RETURN => return self.parse_return(),
                    _ if n == kw::THROW => return self.parse_throw(),
                    _ if n == kw::TRY => return self.parse_try(),
                    _ if n == kw::SWITCH => return self.parse_switch(),
                    _ if n == kw::WITH => return self.parse_with(),
                    _ if n == kw::DEBUGGER => {
                        self.next()?;
                        self.semicolon()?;
                        return Ok(self.node(NodeKind::Debugger, start));
                    }
                    _ if n == kw::IMPORT => {
                        let p = self.peek()?;
                        if p.kind != Tok::LParen && p.kind != Tok::Dot {
                            return self.err(
                                "import declarations are only valid at module top level",
                                start,
                            );
                        }
                    }
                    _ if n == kw::EXPORT => {
                        return self.err(
                            "export declarations are only valid at module top level",
                            start,
                        );
                    }
                    _ => {}
                }
                // Labelled statement?
                if self.peek()?.kind == Tok::Colon && !(self.ctx.yield_ && n == kw::YIELD) {
                    return self.parse_labeled(pos);
                }
            }
            Tok::Ident if self.peek()?.kind == Tok::Colon => {
                return self.parse_labeled(pos);
            }
            _ => {}
        }
        let expr = self.parse_expression()?;
        self.semicolon()?;
        Ok(self.node(
            NodeKind::ExpressionStatement {
                expr,
                directive: false,
            },
            start,
        ))
    }

    fn finish_span(&mut self, id: NodeId, start: u32) -> NodeId {
        let span = self.span(start);
        self.ast.node_mut(id).span = span;
        id
    }

    fn parse_function_statement(&mut self, pos: Pos, start: u32) -> PResult<NodeId> {
        match pos {
            Pos::List => self.parse_function_decl(start, false, false),
            Pos::LabelInList => {
                if self.ctx.strict {
                    return self.err("labelled function declaration in strict mode", start);
                }
                let p = self.peek()?;
                if p.kind == Tok::Star {
                    return self.err("labelled generator declaration", start);
                }
                self.parse_function_decl(start, false, false)
            }
            Pos::Sub | Pos::LabelInSub => self.err(
                "function declaration not allowed in statement position",
                start,
            ),
        }
    }

    fn parse_block_statement(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        self.enter_scope(0);
        let mark = self.scratch.len();
        while !self.at(Tok::RBrace) {
            if self.at(Tok::Eof) {
                return self.unexpected();
            }
            let s = self.parse_statement_list_item()?;
            self.scratch.push(s);
        }
        let body = self.list_from(mark);
        self.exit_scope();
        self.next()?;
        Ok(self.node(NodeKind::Block { body }, start))
    }

    /// Declarations after `var`/`let`/`const`. In a for head (`in_for`), initializer checks are
    /// left to the caller.
    fn parse_var_decl(&mut self, kind: DeclKind, in_for: bool, start: u32) -> PResult<NodeId> {
        let mark = self.scratch.len();
        let bind = if kind == DeclKind::Var {
            Bind::Var
        } else {
            Bind::Lexical
        };
        loop {
            let dstart = self.tok.start;
            let target = self.parse_binding_target()?;
            self.declare_pattern(target, bind)?;
            let init = if self.eat(Tok::Eq)? {
                Some(self.parse_assign()?)
            } else {
                None
            };
            if !in_for && init.is_none() {
                if kind == DeclKind::Const {
                    return self.err("missing initializer in const declaration", dstart);
                }
                if !matches!(self.kind(target), NodeKind::Identifier { .. }) {
                    return self.err("missing initializer in destructuring declaration", dstart);
                }
            }
            let d = self.node(NodeKind::Declarator { target, init }, dstart);
            self.scratch.push(d);
            if !self.eat(Tok::Comma)? {
                break;
            }
        }
        let declarators = self.list_from(mark);
        Ok(self.node(NodeKind::VarDecl { kind, declarators }, start))
    }

    fn parse_paren_expression(&mut self) -> PResult<NodeId> {
        self.expect(Tok::LParen)?;
        let e = self.parse_expression_in()?;
        self.expect(Tok::RParen)?;
        Ok(e)
    }

    /// `if` with `else if` chains parsed iteratively.
    fn parse_if(&mut self) -> PResult<NodeId> {
        let mut chain: Vec<(u32, NodeId, NodeId)> = Vec::new();
        let alternate;
        loop {
            let start = self.tok.start;
            self.next()?;
            let test = self.parse_paren_expression()?;
            let consequent = self.parse_if_body()?;
            chain.push((start, test, consequent));
            if !self.eat_kw(kw::ELSE)? {
                alternate = None;
                break;
            }
            if self.is_kw(kw::IF) {
                continue;
            }
            alternate = Some(self.parse_if_body()?);
            break;
        }
        let mut alt = alternate;
        let mut last = None;
        while let Some((start, test, consequent)) = chain.pop() {
            let n = self.node(
                NodeKind::If {
                    test,
                    consequent,
                    alternate: alt,
                },
                start,
            );
            alt = Some(n);
            last = Some(n);
        }
        match last {
            Some(n) => Ok(n),
            None => self.unexpected(),
        }
    }

    /// Body of `if`/`else`: Annex B.3.4 allows a plain function declaration in sloppy mode.
    fn parse_if_body(&mut self) -> PResult<NodeId> {
        if self.is_kw(kw::FUNCTION) && !self.ctx.strict {
            let start = self.tok.start;
            if self.peek()?.kind == Tok::Star {
                return self.err("generator declaration not allowed here", start);
            }
            self.enter_scope(0);
            let f = self.parse_function_decl(start, false, false)?;
            self.exit_scope();
            return Ok(f);
        }
        self.parse_sub_statement()
    }

    fn parse_loop_body(&mut self) -> PResult<NodeId> {
        self.labels.push(Label {
            name: None,
            kind: LabelKind::Loop,
            stmt_start: self.tok.start,
        });
        let body = self.parse_sub_statement()?;
        self.labels.pop();
        Ok(body)
    }

    fn parse_while(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let test = self.parse_paren_expression()?;
        let body = self.parse_loop_body()?;
        Ok(self.node(NodeKind::While { test, body }, start))
    }

    fn parse_do_while(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let body = self.parse_loop_body()?;
        self.expect_kw(kw::WHILE)?;
        let test = self.parse_paren_expression()?;
        // ASI: a semicolon after do-while is always optional.
        self.eat(Tok::Semi)?;
        Ok(self.node(NodeKind::DoWhile { body, test }, start))
    }

    fn parse_for(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let mut is_await = false;
        if self.is_kw(kw::AWAIT) && self.ctx.await_ {
            is_await = true;
            self.next()?;
        }
        self.expect(Tok::LParen)?;
        self.enter_scope(0);
        let r = self.parse_for_rest(start, is_await);
        self.exit_scope();
        r
    }

    fn parse_for_rest(&mut self, start: u32, is_await: bool) -> PResult<NodeId> {
        let mut init: Option<NodeId> = None;
        if self.at(Tok::Semi) {
            if is_await {
                return self.unexpected();
            }
        } else {
            let decl_kind = if self.is_kw(kw::VAR) {
                Some(DeclKind::Var)
            } else if self.is_kw(kw::CONST) {
                Some(DeclKind::Const)
            } else if self.is_kw(kw::LET) && self.let_starts_for_declaration()? {
                Some(DeclKind::Let)
            } else {
                None
            };
            if let Some(kind) = decl_kind {
                let dstart = self.tok.start;
                self.next()?;
                let saved_in = self.no_in;
                self.no_in = true;
                let decl = self.parse_var_decl(kind, true, dstart)?;
                self.no_in = saved_in;
                let NodeKind::VarDecl { declarators, .. } = self.kind(decl) else {
                    return self.unexpected();
                };
                let decls: Vec<NodeId> = self.ast.list(declarators).to_vec();
                let is_of = self.is_kw(kw::OF);
                if (is_of || self.is_kw(kw::IN)) && decls.len() == 1 {
                    if let Some(&d) = decls.first() {
                        if let NodeKind::Declarator {
                            target,
                            init: Some(_),
                        } = self.kind(d)
                        {
                            // Annex B.3.5: `for (var x = 1 in o)` in sloppy mode.
                            let annex_b = !is_of
                                && !self.ctx.strict
                                && kind == DeclKind::Var
                                && matches!(self.kind(target), NodeKind::Identifier { .. });
                            if !annex_b {
                                return self.err(
                                    "for-in/of declaration may not have an initializer",
                                    self.ast.node(d).span.start,
                                );
                            }
                        }
                    }
                    return self.parse_for_in_of(start, decl, is_of, is_await);
                }
                if is_await {
                    return self.unexpected();
                }
                for &d in &decls {
                    if let NodeKind::Declarator { target, init: None } = self.kind(d) {
                        if kind == DeclKind::Const
                            || !matches!(self.kind(target), NodeKind::Identifier { .. })
                        {
                            return self.err(
                                "missing initializer in declaration",
                                self.ast.node(d).span.start,
                            );
                        }
                    }
                }
                init = Some(decl);
            } else {
                let starts_with_let = self.is_kw(kw::LET);
                let starts_with_async = self.is_kw(kw::ASYNC) && {
                    let p = self.peek()?;
                    Self::tok_is_kw(&p, kw::OF)
                };
                let saved_in = self.no_in;
                self.no_in = true;
                let saved_pending = self.pending_cover.take();
                let e = if starts_with_async && self.peek2()?.kind != Tok::Arrow {
                    // `for (async of …)`: `async` is an identifier, not an arrow head.
                    let t = self.tok;
                    self.check_ident_ref(t.name(), t.start)?;
                    self.next()?;
                    self.node(NodeKind::Identifier { name: t.name() }, t.start)
                } else {
                    self.parse_expression_cover()?
                };
                self.no_in = saved_in;
                let is_of = self.is_kw(kw::OF);
                if is_of || self.is_kw(kw::IN) {
                    if is_of && starts_with_let {
                        return self.err("for-of left side may not start with let", start);
                    }
                    if is_of
                        && starts_with_async
                        && !is_await
                        && matches!(self.kind(e), NodeKind::Identifier { .. })
                    {
                        return self.err("for-of left side may not be async", start);
                    }
                    if self.is_pattern_literal(e) {
                        self.reinterpret_as_pattern(e, false)?;
                    } else {
                        if let Some((at, msg)) = self.pending_cover {
                            return self.err(msg, at);
                        }
                        self.check_simple_target(e)?;
                    }
                    self.pending_cover = saved_pending;
                    return self.parse_for_in_of(start, e, is_of, is_await);
                }
                if let Some((at, msg)) = self.pending_cover {
                    return self.err(msg, at);
                }
                self.pending_cover = saved_pending;
                if is_await {
                    return self.unexpected();
                }
                init = Some(e);
            }
        }
        self.expect(Tok::Semi)?;
        let test = if self.at(Tok::Semi) {
            None
        } else {
            Some(self.parse_expression_in()?)
        };
        self.expect(Tok::Semi)?;
        let update = if self.at(Tok::RParen) {
            None
        } else {
            Some(self.parse_expression_in()?)
        };
        self.expect(Tok::RParen)?;
        let body = self.parse_loop_body()?;
        Ok(self.node(
            NodeKind::For {
                init,
                test,
                update,
                body,
            },
            start,
        ))
    }

    /// `let` in a for head starts a declaration when followed by `[`, `{` or an identifier.
    fn let_starts_for_declaration(&mut self) -> PResult<bool> {
        let p = self.peek()?;
        Ok(match p.kind {
            Tok::LBracket | Tok::LBrace => true,
            // `for (let of of x)` declares `of`; `for (let in o)` uses `let` as a name.
            Tok::Ident => !(Self::tok_is_kw(&p, kw::IN) || Self::tok_is_kw(&p, kw::INSTANCEOF)),
            _ => false,
        })
    }

    fn parse_for_in_of(
        &mut self,
        start: u32,
        left: NodeId,
        is_of: bool,
        is_await: bool,
    ) -> PResult<NodeId> {
        if is_await && !is_of {
            return self.unexpected();
        }
        self.next()?;
        let right = if is_of {
            self.parse_assign_in()?
        } else {
            self.parse_expression_in()?
        };
        self.expect(Tok::RParen)?;
        let body = self.parse_loop_body()?;
        Ok(if is_of {
            self.node(
                NodeKind::ForOf {
                    left,
                    right,
                    body,
                    is_await,
                },
                start,
            )
        } else {
            self.node(NodeKind::ForIn { left, right, body }, start)
        })
    }

    fn parse_jump(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        let is_break = self.is_kw(kw::BREAK);
        self.next()?;
        let mut label: Option<Name> = None;
        if self.at(Tok::Ident) && !self.tok.newline_before {
            let t = self.tok;
            self.check_ident_ref(t.name(), t.start)?;
            label = Some(t.name());
            self.next()?;
        }
        let ok = match label {
            Some(l) => self
                .labels
                .iter()
                .any(|lb| lb.name == Some(l) && (is_break || lb.kind == LabelKind::Loop)),
            None => self
                .labels
                .iter()
                .any(|lb| lb.kind == LabelKind::Loop || (is_break && lb.kind == LabelKind::Switch)),
        };
        if !ok {
            return self.err(
                if label.is_some() {
                    "undefined or invalid label"
                } else if is_break {
                    "break outside a loop or switch"
                } else {
                    "continue outside a loop"
                },
                start,
            );
        }
        self.semicolon()?;
        Ok(self.node(
            if is_break {
                NodeKind::Break { label }
            } else {
                NodeKind::Continue { label }
            },
            start,
        ))
    }

    fn parse_return(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        if !self.ctx.in_function {
            return self.err("return outside a function", start);
        }
        self.next()?;
        let argument = if self.can_insert_semicolon() {
            None
        } else {
            Some(self.parse_expression_in()?)
        };
        self.semicolon()?;
        Ok(self.node(NodeKind::Return { argument }, start))
    }

    fn parse_throw(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        if self.tok.newline_before {
            return self.err("line break after throw", self.tok.start);
        }
        let argument = self.parse_expression_in()?;
        self.semicolon()?;
        Ok(self.node(NodeKind::Throw { argument }, start))
    }

    fn parse_try(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        if !self.at(Tok::LBrace) {
            return self.unexpected();
        }
        let block = self.parse_block_statement()?;
        let mut handler = None;
        let mut finalizer = None;
        if self.is_kw(kw::CATCH) {
            let cstart = self.tok.start;
            self.next()?;
            let mut param = None;
            if self.eat(Tok::LParen)? {
                let p = self.parse_binding_target()?;
                self.expect(Tok::RParen)?;
                param = Some(p);
            }
            let simple = param.is_some_and(|p| matches!(self.kind(p), NodeKind::Identifier { .. }));
            self.enter_scope(if simple { scope::SIMPLE_CATCH } else { 0 });
            if let Some(p) = param {
                if simple {
                    let (n, at) = self.ident_of(p);
                    self.declare(n, Bind::SimpleCatch, at)?;
                } else {
                    self.declare_pattern(p, Bind::Lexical)?;
                }
            }
            if !self.at(Tok::LBrace) {
                return self.unexpected();
            }
            let bstart = self.tok.start;
            self.next()?;
            let mark = self.scratch.len();
            while !self.at(Tok::RBrace) {
                if self.at(Tok::Eof) {
                    return self.unexpected();
                }
                let s = self.parse_statement_list_item()?;
                self.scratch.push(s);
            }
            let body = self.list_from(mark);
            self.exit_scope();
            self.next()?;
            let body = self.node(NodeKind::Block { body }, bstart);
            handler = Some(self.node(NodeKind::Catch { param, body }, cstart));
        }
        if self.eat_kw(kw::FINALLY)? {
            if !self.at(Tok::LBrace) {
                return self.unexpected();
            }
            finalizer = Some(self.parse_block_statement()?);
        }
        if handler.is_none() && finalizer.is_none() {
            return self.err("try without catch or finally", start);
        }
        Ok(self.node(
            NodeKind::Try {
                block,
                handler,
                finalizer,
            },
            start,
        ))
    }

    fn parse_switch(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let discriminant = self.parse_paren_expression()?;
        self.expect(Tok::LBrace)?;
        self.enter_scope(0);
        self.labels.push(Label {
            name: None,
            kind: LabelKind::Switch,
            stmt_start: start,
        });
        let mark = self.scratch.len();
        let mut has_default = false;
        while !self.at(Tok::RBrace) {
            let cstart = self.tok.start;
            let test = if self.eat_kw(kw::CASE)? {
                Some(self.parse_expression_in()?)
            } else if self.eat_kw(kw::DEFAULT)? {
                if has_default {
                    return self.err("multiple default clauses in switch", cstart);
                }
                has_default = true;
                None
            } else {
                return self.unexpected();
            };
            self.expect(Tok::Colon)?;
            let bmark = self.scratch.len();
            while !self.at(Tok::RBrace) && !self.is_kw(kw::CASE) && !self.is_kw(kw::DEFAULT) {
                if self.at(Tok::Eof) {
                    return self.unexpected();
                }
                let s = self.parse_statement_list_item()?;
                self.scratch.push(s);
            }
            let body = self.list_from(bmark);
            let c = self.node(NodeKind::SwitchCase { test, body }, cstart);
            self.scratch.push(c);
        }
        let cases = self.list_from(mark);
        self.labels.pop();
        self.exit_scope();
        self.next()?;
        Ok(self.node(
            NodeKind::Switch {
                discriminant,
                cases,
            },
            start,
        ))
    }

    fn parse_with(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        if self.ctx.strict {
            return self.err("with statement in strict mode", start);
        }
        self.next()?;
        let object = self.parse_paren_expression()?;
        let body = self.parse_sub_statement()?;
        Ok(self.node(NodeKind::With { object, body }, start))
    }

    fn parse_labeled(&mut self, pos: Pos) -> PResult<NodeId> {
        let start = self.tok.start;
        let t = self.tok;
        self.check_ident_ref(t.name(), t.start)?;
        let name = t.name();
        if self.labels.iter().any(|l| l.name == Some(name)) {
            return self.err("duplicate label", start);
        }
        self.next()?;
        self.expect(Tok::Colon)?;
        let body_start = self.tok.start;
        let kind = if self.is_kw(kw::FOR) || self.is_kw(kw::WHILE) || self.is_kw(kw::DO) {
            LabelKind::Loop
        } else {
            LabelKind::Other
        };
        for l in self.labels.iter_mut().rev() {
            if l.stmt_start == start {
                l.stmt_start = body_start;
                l.kind = kind;
            } else {
                break;
            }
        }
        self.labels.push(Label {
            name: Some(name),
            kind,
            stmt_start: body_start,
        });
        let inner = match pos {
            Pos::List | Pos::LabelInList => Pos::LabelInList,
            Pos::Sub | Pos::LabelInSub => Pos::LabelInSub,
        };
        let body = self.parse_statement(inner)?;
        self.labels.pop();
        Ok(self.node(NodeKind::Labeled { label: name, body }, start))
    }

    // ----- modules -----

    pub(super) fn parse_module_item(&mut self) -> PResult<NodeId> {
        if self.is_kw(kw::IMPORT) {
            let p = self.peek()?;
            if p.kind != Tok::LParen && p.kind != Tok::Dot {
                return self.parse_import();
            }
        }
        if self.is_kw(kw::EXPORT) {
            return self.parse_export();
        }
        self.parse_statement_list_item()
    }

    fn parse_module_source(&mut self) -> PResult<NodeId> {
        if !self.at(Tok::String) {
            return self.unexpected();
        }
        let t = self.tok;
        self.check_literal(&t)?;
        self.next()?;
        Ok(self.node(NodeKind::String(StrId(t.value)), t.start))
    }

    fn parse_import_binding(&mut self) -> PResult<NodeId> {
        let id = self.parse_binding_ident()?;
        let (n, at) = self.ident_of(id);
        if n == kw::LET {
            return self.err("let is not a valid import binding", at);
        }
        self.declare(n, Bind::Lexical, at)?;
        Ok(id)
    }

    fn parse_import(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        let mark = self.scratch.len();
        if !self.at(Tok::String) {
            let mut need_more = true;
            if self.at(Tok::Ident) {
                let s = self.tok.start;
                let local = self.parse_import_binding()?;
                let d = self.node(NodeKind::ImportDefault { local }, s);
                self.scratch.push(d);
                need_more = self.eat(Tok::Comma)?;
                if need_more && !self.at(Tok::Star) && !self.at(Tok::LBrace) {
                    return self.unexpected();
                }
            }
            if need_more {
                if self.at(Tok::Star) {
                    let s = self.tok.start;
                    self.next()?;
                    self.expect_kw(kw::AS)?;
                    let local = self.parse_import_binding()?;
                    let d = self.node(NodeKind::ImportNamespace { local }, s);
                    self.scratch.push(d);
                } else if self.at(Tok::LBrace) {
                    self.next()?;
                    while !self.at(Tok::RBrace) {
                        let s = self.tok.start;
                        let t = self.tok;
                        let imported = self.parse_ident_name()?;
                        let local = if self.eat_kw(kw::AS)? {
                            self.parse_import_binding()?
                        } else {
                            // `import { x }`: x must be a valid binding identifier.
                            self.check_binding(t.name(), t.start)?;
                            if t.name() == kw::LET {
                                return self.err("let is not a valid import binding", t.start);
                            }
                            self.declare(t.name(), Bind::Lexical, t.start)?;
                            self.node(NodeKind::Identifier { name: t.name() }, t.start)
                        };
                        let d = self.node(NodeKind::ImportSpecifier { imported, local }, s);
                        self.scratch.push(d);
                        if !self.eat(Tok::Comma)? {
                            break;
                        }
                    }
                    self.expect(Tok::RBrace)?;
                } else {
                    return self.unexpected();
                }
            }
            self.expect_kw(kw::FROM)?;
        }
        let source = self.parse_module_source()?;
        self.semicolon()?;
        let specifiers = self.list_from(mark);
        Ok(self.node(NodeKind::Import { specifiers, source }, start))
    }

    fn add_export(&mut self, name: Name, at: u32) -> PResult<()> {
        if !self.exported.insert(name) {
            return self.err("duplicate export name", at);
        }
        Ok(())
    }

    fn export_declared_names(&mut self, decl: NodeId) -> PResult<()> {
        let mut names = Vec::new();
        match self.kind(decl) {
            NodeKind::VarDecl { declarators, .. } => {
                let ds: Vec<NodeId> = self.ast.list(declarators).to_vec();
                for d in ds {
                    if let NodeKind::Declarator { target, .. } = self.kind(d) {
                        self.bound_names(target, &mut names);
                    }
                }
            }
            NodeKind::Function(f) => {
                if let Some(id) = f.id {
                    names.push(self.ident_of(id));
                }
            }
            NodeKind::Class(c) => {
                if let Some(id) = c.id {
                    names.push(self.ident_of(id));
                }
            }
            _ => {}
        }
        for (n, at) in names {
            self.add_export(n, at)?;
        }
        Ok(())
    }

    fn parse_export(&mut self) -> PResult<NodeId> {
        let start = self.tok.start;
        self.next()?;
        if self.at(Tok::Star) {
            self.next()?;
            let mut exported = None;
            if self.eat_kw(kw::AS)? {
                let at = self.tok.start;
                let n = self.parse_ident_name()?;
                self.add_export(n, at)?;
                exported = Some(n);
            }
            self.expect_kw(kw::FROM)?;
            let source = self.parse_module_source()?;
            self.semicolon()?;
            return Ok(self.node(NodeKind::ExportAll { exported, source }, start));
        }
        if self.at(Tok::LBrace) {
            self.next()?;
            let mark = self.scratch.len();
            let mut locals: Vec<(Name, u32, bool)> = Vec::new();
            while !self.at(Tok::RBrace) {
                let s = self.tok.start;
                let t = self.tok;
                let local = self.parse_ident_name()?;
                let exported = if self.eat_kw(kw::AS)? {
                    let at = self.tok.start;
                    let e = self.parse_ident_name()?;
                    self.add_export(e, at)?;
                    e
                } else {
                    self.add_export(local, s)?;
                    local
                };
                locals.push((local, s, t.flags & F_ESCAPED != 0));
                let d = self.node(NodeKind::ExportSpecifier { local, exported }, s);
                self.scratch.push(d);
                if !self.eat(Tok::Comma)? {
                    break;
                }
            }
            self.expect(Tok::RBrace)?;
            let source = if self.eat_kw(kw::FROM)? {
                Some(self.parse_module_source()?)
            } else {
                for &(n, at, _) in &locals {
                    // Local names must be valid identifier references.
                    if super::is_reserved_always(n)
                        || super::is_strict_reserved(n)
                        || n == kw::AWAIT
                    {
                        return self.err("invalid local name in export", at);
                    }
                    self.export_locals.push((n, at));
                }
                None
            };
            self.semicolon()?;
            let specifiers = self.list_from(mark);
            return Ok(self.node(
                NodeKind::ExportNamed {
                    declaration: None,
                    specifiers,
                    source,
                },
                start,
            ));
        }
        if self.is_kw(kw::DEFAULT) {
            let at = self.tok.start;
            self.next()?;
            self.add_export(kw::DEFAULT, at)?;
            let vstart = self.tok.start;
            let value = if self.is_kw(kw::FUNCTION) {
                self.parse_function_decl(vstart, false, true)?
            } else if self.is_kw(kw::ASYNC)
                && Self::tok_is_kw(&self.peek()?, kw::FUNCTION)
                && !self.peek()?.newline_before
            {
                self.next()?;
                self.parse_function_decl(vstart, true, true)?
            } else if self.is_kw(kw::CLASS) {
                self.parse_class(vstart, true, true)?
            } else {
                let e = self.parse_assign_in()?;
                self.semicolon()?;
                e
            };
            return Ok(self.node(NodeKind::ExportDefault { value }, start));
        }
        // export declaration
        let dstart = self.tok.start;
        let decl = if self.is_kw(kw::VAR) {
            self.next()?;
            let d = self.parse_var_decl(DeclKind::Var, false, dstart)?;
            self.semicolon()?;
            d
        } else if self.is_kw(kw::CONST) {
            self.next()?;
            let d = self.parse_var_decl(DeclKind::Const, false, dstart)?;
            self.semicolon()?;
            d
        } else if self.is_kw(kw::LET) {
            self.next()?;
            let d = self.parse_var_decl(DeclKind::Let, false, dstart)?;
            self.semicolon()?;
            d
        } else if self.is_kw(kw::FUNCTION) {
            self.parse_function_decl(dstart, false, false)?
        } else if self.is_kw(kw::ASYNC) {
            let p = self.peek()?;
            if !Self::tok_is_kw(&p, kw::FUNCTION) || p.newline_before {
                return self.unexpected();
            }
            self.next()?;
            self.parse_function_decl(dstart, true, false)?
        } else if self.is_kw(kw::CLASS) {
            self.parse_class(dstart, true, false)?
        } else {
            return self.unexpected();
        };
        let decl = self.finish_span(decl, dstart);
        self.export_declared_names(decl)?;
        Ok(self.node(
            NodeKind::ExportNamed {
                declaration: Some(decl),
                specifiers: ListId::default(),
                source: None,
            },
            start,
        ))
    }

    pub(super) fn check_exports(&mut self) -> PResult<()> {
        let locals = std::mem::take(&mut self.export_locals);
        for (n, at) in locals {
            if !self.declared_at_top(n) {
                return self.err("export of an undeclared name", at);
            }
        }
        Ok(())
    }
}
