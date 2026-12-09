//! Functions, arrows, methods and classes (ECMA-262 §15).

use std::collections::HashSet;

use super::scope::{self, Bind};
use super::{PResult, Parser, kw};
use crate::ast::{Class, FnFlags, Function, ListId, MethodKind, Name, NodeId, NodeKind};
use crate::lexer::Tok;

/// No accessor / getter / setter (method parameter-count rules).
pub(super) const PLAIN: u8 = 0;
pub(super) const GETTER: u8 = 1;
pub(super) const SETTER: u8 = 2;

impl Parser<'_> {
    /// Do function declarations in the current scope bind like `var`?
    fn current_functions_are_var(&self) -> bool {
        // Mirrors `Scope::functions_are_var` for the innermost scope.
        self.innermost_is_var_scope()
    }

    /// `function` expression; the current token is `function`.
    pub(super) fn parse_function_expr(&mut self, start: u32, is_async: bool) -> PResult<NodeId> {
        self.next()?;
        let is_gen = self.eat(Tok::Star)?;
        let mut flags = 0;
        if is_async {
            flags |= FnFlags::ASYNC;
        }
        if is_gen {
            flags |= FnFlags::GENERATOR;
        }
        let id = if self.at(Tok::Ident) {
            // The name of a function expression is in the function's own [Yield]/[Await].
            let saved = self.ctx;
            self.ctx.yield_ = is_gen;
            self.ctx.await_ = is_async;
            self.ctx.gen_params = false;
            self.ctx.async_params = false;
            self.ctx.static_block = false;
            let r = self.parse_binding_ident();
            self.ctx = saved;
            Some(r?)
        } else {
            None
        };
        self.parse_function_rest(start, id, flags, PLAIN)
    }

    /// `function` declaration; the current token is `function`.
    pub(super) fn parse_function_decl(
        &mut self,
        start: u32,
        is_async: bool,
        name_optional: bool,
    ) -> PResult<NodeId> {
        self.next()?;
        let is_gen = self.eat(Tok::Star)?;
        let mut flags = FnFlags::DECLARATION;
        if is_async {
            flags |= FnFlags::ASYNC;
        }
        if is_gen {
            flags |= FnFlags::GENERATOR;
        }
        let id = if self.at(Tok::Ident) {
            Some(self.parse_binding_ident()?)
        } else if name_optional {
            None
        } else {
            return self.unexpected();
        };
        if let Some(id) = id {
            let (name, at) = self.ident_of(id);
            let bind = if self.ctx.strict || is_gen || is_async {
                if self.current_functions_are_var() {
                    Bind::Var
                } else {
                    Bind::Lexical
                }
            } else {
                Bind::Function
            };
            self.declare(name, bind, at)?;
        }
        self.parse_function_rest(start, id, flags, PLAIN)
    }

    pub(super) fn ident_of(&self, id: NodeId) -> (Name, u32) {
        let n = self.ast.node(id);
        match n.kind {
            NodeKind::Identifier { name } => (name, n.span.start),
            _ => (Name(u32::MAX), n.span.start),
        }
    }

    /// Method of a class or object literal; the current token is `(`.
    pub(super) fn parse_method(
        &mut self,
        start: u32,
        flags: u16,
        accessor: u8,
        super_call: bool,
    ) -> PResult<NodeId> {
        let saved = self.ctx;
        self.ctx.super_prop = true;
        self.ctx.super_call = super_call;
        let paren = self.tok.start;
        let r = self.parse_function_rest(start, None, flags | FnFlags::METHOD, accessor);
        self.ctx = saved;
        if let Ok(f) = r {
            self.ast.method_parens.push((f, paren));
        }
        r
    }

    /// Parse one function again from its syntax (lazy compilation); the current token is
    /// where `syntax` says the function's text starts to be parsed.
    pub(super) fn reparse_function(
        &mut self,
        start: u32,
        flags: u16,
        syntax: super::FnSyntax,
    ) -> PResult<NodeId> {
        let is_async = flags & FnFlags::ASYNC != 0;
        match syntax {
            super::FnSyntax::Method { .. } => {
                let f = flags & (FnFlags::ASYNC | FnFlags::GENERATOR);
                self.parse_method(start, f, PLAIN, true)
            }
            super::FnSyntax::Field => {
                // `=`
                self.next()?;
                self.parse_field_initializer(start)
            }
            super::FnSyntax::StaticBlock => {
                // `static`
                self.next()?;
                let b = self.parse_static_block(start)?;
                match self.kind(b) {
                    NodeKind::StaticBlock { body } => Ok(body),
                    _ => self.unexpected(),
                }
            }
            super::FnSyntax::Arrow => {
                if is_async {
                    self.next()?;
                }
                let (params, simple) = if self.at(Tok::LParen) {
                    self.parse_formal_params()?
                } else {
                    let p = self.parse_binding_ident()?;
                    (self.ast.push_list(&[p]), true)
                };
                if !self.at(Tok::Arrow) {
                    return self.unexpected();
                }
                self.parse_arrow_rest(start, params, is_async, simple)
            }
            super::FnSyntax::Plain => {
                if is_async {
                    self.next()?;
                }
                if flags & FnFlags::DECLARATION == 0 {
                    return self.parse_function_expr(start, is_async);
                }
                // A declaration's name is in the enclosing context, so bind it like one.
                self.next()?;
                self.eat(Tok::Star)?;
                let id = if self.at(Tok::Ident) {
                    Some(self.parse_binding_ident()?)
                } else {
                    None
                };
                let keep = FnFlags::DECLARATION | FnFlags::ASYNC | FnFlags::GENERATOR;
                self.parse_function_rest(start, id, flags & keep, PLAIN)
            }
        }
    }

    /// Parameters and body of a non-arrow function (one nesting level).
    fn parse_function_rest(
        &mut self,
        start: u32,
        id: Option<NodeId>,
        flags: u16,
        accessor: u8,
    ) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_function_rest_inner(start, id, flags, accessor);
        self.leave();
        r
    }

    fn parse_function_rest_inner(
        &mut self,
        start: u32,
        id: Option<NodeId>,
        flags: u16,
        accessor: u8,
    ) -> PResult<NodeId> {
        let is_async = flags & FnFlags::ASYNC != 0;
        let is_gen = flags & FnFlags::GENERATOR != 0;
        let method = flags & FnFlags::METHOD != 0;
        let saved_ctx = self.ctx;
        let saved_labels = std::mem::take(&mut self.labels);
        let saved_trackers = (
            self.yield_pos.take(),
            self.await_pos.take(),
            self.await_ident_pos.take(),
        );
        let saved_pending = self.pending_cover.take();
        let saved_in = self.no_in;
        self.no_in = false;
        self.ctx.in_function = true;
        self.ctx.yield_ = is_gen;
        self.ctx.await_ = is_async;
        self.ctx.gen_params = is_gen;
        self.ctx.async_params = is_async;
        self.ctx.new_target = true;
        self.ctx.no_arguments = false;
        self.ctx.static_block = false;
        if !method {
            self.ctx.super_prop = false;
            self.ctx.super_call = false;
        }
        self.enter_scope(scope::FUNCTION);
        let (params, simple) = self.parse_formal_params()?;
        let plist = self.ast.list(params);
        match accessor {
            GETTER if !plist.is_empty() => {
                return self.err("getter must not have parameters", start);
            }
            SETTER
                if plist.len() != 1
                    || plist
                        .first()
                        .is_some_and(|&p| matches!(self.kind(p), NodeKind::Rest { .. })) =>
            {
                return self.err("setter must have exactly one parameter", start);
            }
            _ => {}
        }
        let mut names = Vec::new();
        for &p in self.ast.list(params) {
            self.bound_names(p, &mut names);
        }
        for &(n, at) in &names {
            self.declare(n, Bind::Var, at)?;
        }
        self.ctx.gen_params = false;
        self.ctx.async_params = false;
        let skip = self.skipped(start);
        let (body, became) = match skip {
            Some(sk) => {
                self.skip_to(sk.end)?;
                (self.ast.push_list(&[]), false)
            }
            None => self.parse_function_body(simple)?,
        };
        let strict = self.ctx.strict;
        self.check_params(&names, became, !strict && simple && !method)?;
        if let (true, Some(id)) = (became, id) {
            let (n, at) = self.ident_of(id);
            self.check_binding_strict(n, at)?;
        }
        self.exit_scope();
        self.ctx = saved_ctx;
        self.labels = saved_labels;
        (self.yield_pos, self.await_pos, self.await_ident_pos) = saved_trackers;
        self.pending_cover = saved_pending;
        self.no_in = saved_in;
        let mut f = flags;
        if strict {
            f |= FnFlags::STRICT;
        }
        if simple {
            f |= FnFlags::SIMPLE_PARAMS;
        }
        if let Some(sk) = skip {
            f = sk.flags;
        }
        Ok(self.node(
            NodeKind::Function(Function {
                id,
                params,
                body,
                flags: FnFlags(f),
            }),
            start,
        ))
    }

    /// Duplicate and retroactive strict-mode checks of parameter names.
    fn check_params(&self, names: &[(Name, u32)], became: bool, allow_dups: bool) -> PResult<()> {
        let mut seen = HashSet::new();
        for &(n, at) in names {
            if became {
                self.check_binding_strict(n, at)?;
            }
            if !seen.insert(n) && !allow_dups {
                return self.err("duplicate parameter name", at);
            }
        }
        Ok(())
    }

    /// `( FormalParameters )`; returns the list and whether it is simple.
    fn parse_formal_params(&mut self) -> PResult<(ListId, bool)> {
        self.expect(Tok::LParen)?;
        let mark = self.scratch.len();
        let mut simple = true;
        loop {
            if self.at(Tok::RParen) {
                break;
            }
            if self.at(Tok::Ellipsis) {
                simple = false;
                let s = self.tok.start;
                self.next()?;
                let argument = self.parse_binding_target()?;
                if self.at(Tok::Eq) {
                    return self.err("rest parameter may not have a default", self.tok.start);
                }
                let r = self.node(NodeKind::Rest { argument }, s);
                self.scratch.push(r);
                if !self.at(Tok::RParen) {
                    return self.err("rest parameter must be last", self.tok.start);
                }
                break;
            }
            let e = self.parse_binding_element()?;
            if !matches!(self.kind(e), NodeKind::Identifier { .. }) {
                simple = false;
            }
            self.scratch.push(e);
            if !self.eat(Tok::Comma)? {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        Ok((self.list_from(mark), simple))
    }

    /// `{ FunctionBody }`; returns the statements and whether a directive made it strict.
    fn parse_function_body(&mut self, simple: bool) -> PResult<(ListId, bool)> {
        self.expect(Tok::LBrace)?;
        let mark = self.scratch.len();
        let became = self.parse_directives(mark, simple)?;
        while !self.at(Tok::RBrace) {
            if self.at(Tok::Eof) {
                return self.unexpected();
            }
            let s = self.parse_statement_list_item()?;
            self.scratch.push(s);
        }
        let body = self.list_from(mark);
        self.next()?;
        Ok((body, became))
    }

    /// After arrow parameters; the current token is `=>` (one nesting level).
    pub(super) fn parse_arrow_rest(
        &mut self,
        start: u32,
        params: ListId,
        is_async: bool,
        simple: bool,
    ) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_arrow_rest_inner(start, params, is_async, simple);
        self.leave();
        r
    }

    fn parse_arrow_rest_inner(
        &mut self,
        start: u32,
        params: ListId,
        is_async: bool,
        simple: bool,
    ) -> PResult<NodeId> {
        self.next()?;
        let mut names = Vec::new();
        for &p in self.ast.list(params) {
            self.bound_names(p, &mut names);
        }
        if is_async {
            if let Some(&(_, at)) = names.iter().find(|(n, _)| *n == kw::AWAIT) {
                return self.err("await is not a valid parameter name here", at);
            }
        }
        let saved_ctx = self.ctx;
        let saved_labels = std::mem::take(&mut self.labels);
        let saved_trackers = (
            self.yield_pos.take(),
            self.await_pos.take(),
            self.await_ident_pos.take(),
        );
        let saved_pending = self.pending_cover.take();
        self.ctx.in_function = true;
        self.ctx.yield_ = false;
        self.ctx.await_ = is_async;
        self.ctx.gen_params = false;
        self.ctx.async_params = false;
        self.ctx.static_block = false;
        self.enter_scope(scope::FUNCTION);
        for &(n, at) in &names {
            self.declare(n, Bind::Var, at)?;
        }
        let mut flags = FnFlags::ARROW;
        if is_async {
            flags |= FnFlags::ASYNC;
        }
        let skip = self.skipped(start);
        let (body, became) = if let Some(sk) = skip {
            self.skip_to(sk.end)?;
            (self.ast.push_list(&[]), false)
        } else if self.at(Tok::LBrace) {
            let saved_in = self.no_in;
            self.no_in = false;
            let r = self.parse_function_body(simple)?;
            self.no_in = saved_in;
            r
        } else {
            flags |= FnFlags::EXPRESSION_BODY;
            let e = self.parse_assign()?;
            (self.ast.push_list(&[e]), false)
        };
        let strict = self.ctx.strict;
        self.check_params(&names, became, false)?;
        self.exit_scope();
        self.ctx = saved_ctx;
        self.labels = saved_labels;
        (self.yield_pos, self.await_pos, self.await_ident_pos) = saved_trackers;
        self.pending_cover = saved_pending;
        if strict {
            flags |= FnFlags::STRICT;
        }
        if simple {
            flags |= FnFlags::SIMPLE_PARAMS;
        }
        if let Some(sk) = skip {
            flags = sk.flags;
        }
        Ok(self.node(
            NodeKind::Function(Function {
                id: None,
                params,
                body,
                flags: FnFlags(flags),
            }),
            start,
        ))
    }

    /// `class`; the current token is `class`.
    pub(super) fn parse_class(
        &mut self,
        start: u32,
        declaration: bool,
        name_optional: bool,
    ) -> PResult<NodeId> {
        self.enter()?;
        let r = self.parse_class_inner(start, declaration, name_optional);
        self.leave();
        r
    }

    fn parse_class_inner(
        &mut self,
        start: u32,
        declaration: bool,
        name_optional: bool,
    ) -> PResult<NodeId> {
        self.next()?;
        let saved_strict = self.ctx.strict;
        self.ctx.strict = true;
        let id = if self.at(Tok::Ident) && !self.is_kw(kw::EXTENDS) {
            Some(self.parse_binding_ident()?)
        } else if declaration && !name_optional {
            return self.unexpected();
        } else {
            None
        };
        if declaration {
            if let Some(id) = id {
                let (n, at) = self.ident_of(id);
                self.declare(n, Bind::Lexical, at)?;
            }
        }
        let super_class = if self.eat_kw(kw::EXTENDS)? {
            let saved = self.pending_cover.take();
            let e = self.parse_lhs()?;
            if self.is_bare_arrow(e) {
                return self.err(
                    "arrow function is not a valid class heritage",
                    self.ast.node(e).span.start,
                );
            }
            if let Some((at, msg)) = self.pending_cover {
                return self.err(msg, at);
            }
            self.pending_cover = saved;
            Some(e)
        } else {
            None
        };
        self.expect(Tok::LBrace)?;
        let mark = self.scratch.len();
        let mut has_ctor = false;
        self.privates.push(super::PrivScope::default());
        loop {
            if self.eat(Tok::Semi)? {
                continue;
            }
            if self.at(Tok::RBrace) {
                break;
            }
            let m = self.parse_class_element(super_class.is_some(), &mut has_ctor)?;
            self.scratch.push(m);
        }
        let body = self.list_from(mark);
        self.close_private_scope()?;
        self.ctx.strict = saved_strict;
        self.expect(Tok::RBrace)?;
        Ok(self.node(
            NodeKind::Class(Class {
                id,
                super_class,
                body,
                declaration,
            }),
            start,
        ))
    }

    /// Run `f` as the body of a synthesized method (field initializer or static block):
    /// a strict function scope without `arguments`, `yield`, `await` or `super()`.
    fn in_synth_method<T>(
        &mut self,
        static_block: bool,
        f: impl FnOnce(&mut Self) -> PResult<T>,
    ) -> PResult<T> {
        self.enter()?;
        let saved_ctx = self.ctx;
        let saved_labels = std::mem::take(&mut self.labels);
        let saved_trackers = (
            self.yield_pos.take(),
            self.await_pos.take(),
            self.await_ident_pos.take(),
        );
        let saved_pending = self.pending_cover.take();
        let saved_in = self.no_in;
        self.no_in = false;
        // An outer generator / async context still reserves `yield` / `await` as names.
        self.ctx.gen_params = saved_ctx.yield_ || saved_ctx.gen_params;
        self.ctx.async_params = saved_ctx.await_ || saved_ctx.async_params;
        self.ctx.in_function = !static_block;
        self.ctx.yield_ = false;
        self.ctx.await_ = false;
        self.ctx.new_target = true;
        self.ctx.super_prop = true;
        self.ctx.super_call = false;
        self.ctx.no_arguments = true;
        self.ctx.static_block = static_block;
        self.enter_scope(scope::FUNCTION);
        let r = f(self);
        self.exit_scope();
        self.ctx = saved_ctx;
        self.labels = saved_labels;
        (self.yield_pos, self.await_pos, self.await_ident_pos) = saved_trackers;
        self.pending_cover = saved_pending;
        self.no_in = saved_in;
        self.leave();
        r
    }

    /// `= AssignmentExpression` of a field, after `=`: a method-like function whose
    /// expression body is the initializer.
    fn parse_field_initializer(&mut self, start: u32) -> PResult<NodeId> {
        let e = self.in_synth_method(false, |p| p.parse_assign())?;
        let body = self.ast.push_list(&[e]);
        let params = self.ast.push_list(&[]);
        Ok(self.node(
            NodeKind::Function(Function {
                id: None,
                params,
                body,
                flags: FnFlags(
                    FnFlags::METHOD
                        | FnFlags::EXPRESSION_BODY
                        | FnFlags::STRICT
                        | FnFlags::SIMPLE_PARAMS,
                ),
            }),
            start,
        ))
    }

    /// `static { ... }`; the current token is `{`.
    fn parse_static_block(&mut self, start: u32) -> PResult<NodeId> {
        let body = self.in_synth_method(true, |p| {
            p.expect(Tok::LBrace)?;
            let mark = p.scratch.len();
            while !p.at(Tok::RBrace) {
                if p.at(Tok::Eof) {
                    return p.unexpected();
                }
                let s = p.parse_statement_list_item()?;
                p.scratch.push(s);
            }
            let body = p.list_from(mark);
            p.next()?;
            Ok(body)
        })?;
        let params = self.ast.push_list(&[]);
        let f = self.node(
            NodeKind::Function(Function {
                id: None,
                params,
                body,
                flags: FnFlags(FnFlags::METHOD | FnFlags::STRICT | FnFlags::SIMPLE_PARAMS),
            }),
            start,
        );
        Ok(self.node(NodeKind::StaticBlock { body: f }, start))
    }

    fn parse_class_element(&mut self, derived: bool, has_ctor: &mut bool) -> PResult<NodeId> {
        let start = self.tok.start;
        let mut is_static = false;
        if self.is_kw(kw::STATIC)
            && !matches!(
                self.peek()?.kind,
                Tok::LParen | Tok::Eq | Tok::Semi | Tok::RBrace
            )
        {
            is_static = true;
            self.next()?;
            if self.at(Tok::LBrace) {
                return self.parse_static_block(start);
            }
        }
        let mut flags = 0u16;
        let mut accessor = PLAIN;
        if self.is_kw(kw::ASYNC)
            && (self.modifier_applies()? || self.peek()?.kind == Tok::PrivateName)
            && !self.peek()?.newline_before
        {
            flags |= FnFlags::ASYNC;
            self.next()?;
        }
        if self.at(Tok::Star) {
            flags |= FnFlags::GENERATOR;
            self.next()?;
        }
        if flags == 0 && (self.is_kw(kw::GET) || self.is_kw(kw::SET)) {
            let p = self.peek()?;
            if matches!(
                p.kind,
                Tok::Ident
                    | Tok::String
                    | Tok::Number
                    | Tok::BigInt
                    | Tok::LBracket
                    | Tok::PrivateName
            ) {
                accessor = if self.is_kw(kw::GET) { GETTER } else { SETTER };
                self.next()?;
            }
        }
        let (key, computed, sname, private) = if self.at(Tok::PrivateName) {
            let t = self.tok;
            self.next()?;
            let n = self.node(NodeKind::PrivateName { name: t.name() }, t.start);
            (n, false, None, Some((t.name(), t.start)))
        } else {
            let (k, c, s) = self.parse_property_name()?;
            (k, c, s, None)
        };
        let static_bit = if is_static { super::PRIV_STATIC } else { 0 };
        if !self.at(Tok::LParen) && flags == 0 && accessor == PLAIN {
            // A field.
            if !computed && sname == Some(kw::CONSTRUCTOR) {
                return self.err("classes may not have a field named constructor", start);
            }
            if !computed && is_static && sname == Some(kw::PROTOTYPE) {
                return self.err("classes may not have a static field named prototype", start);
            }
            if let Some((n, at)) = private {
                self.declare_private(n, super::PRIV_OTHER | static_bit, at)?;
            }
            let value = if self.at(Tok::Eq) {
                let s = self.tok.start;
                self.next()?;
                Some(self.parse_field_initializer(s)?)
            } else {
                None
            };
            if !self.eat(Tok::Semi)? && !self.at(Tok::RBrace) && !self.tok.newline_before {
                return self.unexpected();
            }
            return Ok(self.node(
                NodeKind::Field {
                    key,
                    value,
                    is_static,
                    computed,
                },
                start,
            ));
        }
        if let Some((n, at)) = private {
            let k = match accessor {
                GETTER => super::PRIV_GET,
                SETTER => super::PRIV_SET,
                _ => super::PRIV_OTHER,
            };
            self.declare_private(n, k | static_bit, at)?;
        }
        let mut kind = match accessor {
            GETTER => MethodKind::Get,
            SETTER => MethodKind::Set,
            _ => MethodKind::Method,
        };
        if private.is_none() && !computed && !is_static && sname == Some(kw::CONSTRUCTOR) {
            if kind != MethodKind::Method || flags != 0 {
                return self.err("class constructor may not be special", start);
            }
            if *has_ctor {
                return self.err("duplicate class constructor", start);
            }
            *has_ctor = true;
            kind = MethodKind::Constructor;
        }
        if !computed && is_static && sname == Some(kw::PROTOTYPE) {
            return self.err(
                "classes may not have a static member named prototype",
                start,
            );
        }
        if !self.at(Tok::LParen) {
            return self.unexpected();
        }
        let value = self.parse_method(
            start,
            flags,
            accessor,
            kind == MethodKind::Constructor && derived,
        )?;
        Ok(self.node(
            NodeKind::Method {
                key,
                value,
                kind,
                is_static,
                computed,
            },
            start,
        ))
    }
}
